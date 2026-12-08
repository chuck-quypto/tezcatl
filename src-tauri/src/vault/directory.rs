use super::DirectoryId;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Write},
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

#[cfg(unix)]
mod recovery;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

const RECOVERY_PREFIX: &str = ".tezcatl-recovery-";
const RECOVERY_ARCHIVE: &str = ".tezcatl-recovery-archive";
const DRAFT_NAME: &str = "draft";
const REVISION_NAME: &str = ".revision";
const PENDING_REVISION: &str = ".pending-revision";

#[cfg(windows)]
pub(super) fn note_encrypted(file: &File) -> io::Result<bool> {
    windows::encrypted(file)
}

pub(super) fn recovery_name(name: &OsStr) -> bool {
    name.eq_ignore_ascii_case(RECOVERY_ARCHIVE)
        || name
            .to_str()
            .and_then(|name| name.split_at_checked(RECOVERY_PREFIX.len()))
            .filter(|(prefix, _)| prefix.eq_ignore_ascii_case(RECOVERY_PREFIX))
            .and_then(|(_, suffix)| suffix.split_once('-'))
            .is_some_and(|(pid, id)| pid.parse::<u32>().is_ok() && id.parse::<u64>().is_ok())
}

pub(super) fn revision(mut file: impl io::Read) -> io::Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

pub(crate) fn link_count(file: &File) -> io::Result<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(file.metadata()?.nlink())
    }
    #[cfg(windows)]
    {
        windows::link_count(file)
    }
}

// Traversing a parent requires search permission. Listing the selected directory
// opens its own read descriptor when needed.
#[cfg(target_os = "linux")]
const DIRECTORY_ACCESS: i32 = libc::O_PATH | libc::O_DIRECTORY;
#[cfg(target_os = "macos")]
const DIRECTORY_ACCESS: i32 = libc::O_SEARCH;
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
const DIRECTORY_ACCESS: i32 = libc::O_RDONLY | libc::O_DIRECTORY;

// The path is a label. Children are opened and changed through the directory handle.
pub(crate) struct Directory {
    path: PathBuf,
    file: File,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct DirectoryApproval {
    #[serde(flatten)]
    id: DirectoryId,
    #[serde(skip)]
    pin: Option<Arc<Directory>>,
}

impl PartialEq for DirectoryApproval {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl DirectoryApproval {
    pub(crate) fn is_pinned(&self) -> bool {
        self.pin.is_some()
    }

    pub(crate) fn matches(&self, directory: &Directory) -> io::Result<bool> {
        let id = directory.identity()?;
        if self.id.volume != id.volume
            || self.id.file != id.file
            || self
                .id
                .created
                .is_some_and(|created| id.created != Some(created))
        {
            return Ok(false);
        }
        if let Some(generation) = self.id.generation {
            #[cfg(unix)]
            return Ok(directory.generation() == Some(generation));
            #[cfg(windows)]
            return Ok(id.generation == Some(generation));
        }
        // A live descriptor prevents the selected inode from being recycled.
        Ok(self.id.created.is_some() || self.is_pinned())
    }
}

impl Directory {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let root = path
            .ancestors()
            .last()
            .filter(|p| p.has_root())
            .ok_or_else(|| io::Error::other("Expected an absolute directory path."))?;
        #[cfg(unix)]
        let file = File::open(root)?;
        #[cfg(windows)]
        let file = windows::root(root)?;
        Self {
            path: root.into(),
            file,
        }
        .descend(path.strip_prefix(root).map_err(io::Error::other)?)
    }

    pub(crate) fn descend(mut self, relative: &Path) -> io::Result<Self> {
        for part in relative.components() {
            let Component::Normal(name) = part else {
                return Err(io::Error::other("Expected a directory name."));
            };
            self = self.child(name)?;
        }
        Ok(self)
    }

    pub(crate) fn identity(&self) -> io::Result<DirectoryId> {
        file_identity(&self.file)
    }

    pub(crate) fn approve(&self) -> io::Result<DirectoryApproval> {
        let id = self.identity()?;
        #[cfg(unix)]
        let id = DirectoryId {
            generation: self.generation(),
            ..id
        };
        let pin = if id.generation.is_none() && id.created.is_none() {
            Some(Arc::new(self.try_clone()?))
        } else {
            None
        };
        Ok(DirectoryApproval { id, pin })
    }

    #[cfg(target_os = "linux")]
    fn generation(&self) -> Option<u64> {
        use std::os::fd::AsRawFd;
        let file = self
            .open_at(OsStr::new("."), libc::O_RDONLY | libc::O_DIRECTORY)
            .ok()?;
        let mut generation = 0u32;
        // SAFETY: the directory fd and ioctl output buffer are valid for the call.
        let result =
            unsafe { libc::ioctl(file.as_raw_fd(), libc::FS_IOC_GETVERSION, &mut generation) };
        (result == 0 && generation != 0).then_some(u64::from(generation))
    }

    #[cfg(any(target_os = "macos", target_os = "freebsd", target_os = "openbsd"))]
    fn generation(&self) -> Option<u64> {
        use std::os::fd::AsRawFd;
        let mut stat = std::mem::MaybeUninit::uninit();
        // SAFETY: fstat writes the stat structure on success.
        if unsafe { libc::fstat(self.file.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
            return None;
        }
        let generation = unsafe { stat.assume_init() }.st_gen as u64;
        (generation != 0).then_some(generation)
    }

    #[cfg(all(
        unix,
        not(any(
            target_os = "linux",
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd"
        ))
    ))]
    fn generation(&self) -> Option<u64> {
        None
    }

    pub(crate) fn child(&self, name: &OsStr) -> io::Result<Self> {
        Ok(Self {
            path: self.path.join(name),
            #[cfg(unix)]
            file: self.open_at(name, DIRECTORY_ACCESS)?,
            #[cfg(windows)]
            file: windows::directory(&self.file, name, false, false)?,
        })
    }

    pub(crate) fn read_file(&self, relative: &Path) -> io::Result<File> {
        let name = relative
            .file_name()
            .ok_or_else(|| io::Error::other("Expected a file name."))?;
        let mut parents = relative.parent().unwrap().components();
        match parents.next() {
            None => self.read_child(name),
            Some(Component::Normal(first)) => self
                .child(first)?
                .descend(parents.as_path())?
                .read_child(name),
            _ => Err(io::Error::other("Expected a relative file path.")),
        }
    }

    // Readers that expose a file's contents also refuse a file with other names: a hard link's
    // other name can sit outside the approved folder, and no path check can see where.
    pub(crate) fn read_exclusive_file(&self, relative: &Path) -> io::Result<File> {
        let file = self.read_file(relative)?;
        if link_count(&file)? != 1 {
            return Err(io::Error::other(
                "Expected a file without other hard links; Tezcatl does not read hard-linked files.",
            ));
        }
        Ok(file)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            path: self.path.clone(),
            file: self.file.try_clone()?,
        })
    }

    pub(crate) fn read_child(&self, name: &OsStr) -> io::Result<File> {
        #[cfg(unix)]
        let file = self.open_at(name, libc::O_RDONLY | libc::O_NONBLOCK)?;
        #[cfg(windows)]
        let file = windows::read(&self.file, name)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || super::linked(&metadata) {
            return Err(io::Error::other(
                "Expected a regular file without links or junctions.",
            ));
        }
        Ok(file)
    }

    pub(crate) fn visit_entries(
        &self,
        visit: impl FnMut(&OsStr, bool) -> super::Result<()>,
    ) -> super::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let mut visit = visit;
            use std::{
                ffi::CStr,
                os::{
                    fd::{AsRawFd, IntoRawFd},
                    unix::ffi::OsStrExt,
                },
                ptr::NonNull,
            };
            // fdopendir takes ownership on success. Give it an independent directory cursor.
            let file = self.open_at(OsStr::new("."), libc::O_RDONLY | libc::O_DIRECTORY)?;
            let dir = NonNull::new(unsafe { libc::fdopendir(file.as_raw_fd()) })
                .ok_or_else(io::Error::last_os_error)?;
            let _ = file.into_raw_fd();
            struct Stream(NonNull<libc::DIR>);
            impl Drop for Stream {
                fn drop(&mut self) {
                    unsafe {
                        libc::closedir(self.0.as_ptr());
                    }
                }
            }
            let stream = Stream(dir);
            loop {
                // SAFETY: only this thread uses the cursor. Each entry is consumed before the next call.
                let entry = unsafe {
                    #[cfg(target_os = "linux")]
                    {
                        *libc::__errno_location() = 0;
                    }
                    #[cfg(target_os = "macos")]
                    {
                        *libc::__error() = 0;
                    }
                    libc::readdir(stream.0.as_ptr())
                };
                if entry.is_null() {
                    let e = io::Error::last_os_error();
                    return if e.raw_os_error() == Some(0) {
                        Ok(())
                    } else {
                        Err(e.into())
                    };
                }
                // readdir records have variable length. Only the NUL-terminated name is needed.
                let name = unsafe { CStr::from_ptr((&raw const (*entry).d_name).cast()) };
                if matches!(name.to_bytes(), b"." | b"..") {
                    continue;
                }
                let mut stat = std::mem::MaybeUninit::uninit();
                if unsafe {
                    libc::fstatat(
                        self.file.as_raw_fd(),
                        name.as_ptr(),
                        stat.as_mut_ptr(),
                        libc::AT_SYMLINK_NOFOLLOW,
                    )
                } != 0
                {
                    return Err(io::Error::last_os_error().into());
                }
                let kind = unsafe { stat.assume_init() }.st_mode & libc::S_IFMT;
                if matches!(kind, libc::S_IFDIR | libc::S_IFREG) {
                    visit(OsStr::from_bytes(name.to_bytes()), kind == libc::S_IFDIR)?;
                }
            }
        }
        #[cfg(windows)]
        {
            windows::visit_entries(&self.file, visit)
        }
        #[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
        {
            let mut visit = visit;
            for entry in std::fs::read_dir(&self.path)? {
                let entry = entry?;
                let meta = std::fs::symlink_metadata(entry.path())?;
                if !super::linked(&meta) && (meta.is_dir() || meta.is_file()) {
                    visit(&entry.file_name(), meta.is_dir())?;
                }
            }
            Ok(())
        }
    }

    pub(crate) fn agent_notes(self) -> io::Result<Self> {
        self.ensure_child(OsStr::new("agent-notes"))
    }

    pub(super) fn ensure_child(&self, name: &OsStr) -> io::Result<Self> {
        match self.create_child(name) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => self.child(name),
            result => result,
        }
    }

    pub(super) fn create_child(&self, name: &OsStr) -> io::Result<Self> {
        self.make_child(name, false)
    }

    fn make_child(&self, name: &OsStr, private: bool) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let mode = if private { 0o700 } else { 0o777 };
            let component = c_name(name)?;
            // SAFETY: the parent descriptor and NUL-terminated name are live.
            if unsafe { libc::mkdirat(self.file.as_raw_fd(), component.as_ptr(), mode) } != 0 {
                return Err(io::Error::last_os_error());
            }
            let child = self.child(name)?;
            if private {
                child.check_private()?;
            }
            Ok(child)
        }
        #[cfg(windows)]
        {
            Ok(Self {
                path: self.path.join(name),
                file: windows::directory(&self.file, name, true, private)?,
            })
        }
    }

    #[cfg(unix)]
    fn check_private(&self) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        let metadata = self.file.metadata()?;
        if metadata.mode() & 0o077 != 0 || metadata.uid() != unsafe { libc::geteuid() } {
            return Err(io::Error::other("Expected a private recovery directory."));
        }
        Ok(())
    }

    #[cfg(unix)]
    pub(crate) fn sync(&self) -> io::Result<()> {
        #[cfg(test)]
        tests::before_directory_sync(self.path())?;
        self.open_at(OsStr::new("."), libc::O_RDONLY | libc::O_DIRECTORY)?
            .sync_all()
    }

    pub(crate) fn unique_child(&self, prefix: &str) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!("{prefix}{}-{id}", std::process::id());
            match self.make_child(OsStr::new(&name), true) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                result => return result,
            }
        }
    }

    pub(crate) fn remove_child_directory(&self, child: &Self) -> io::Result<()> {
        let name = child.path.file_name().unwrap();
        let expected = child.identity()?;
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            if self.child(name)?.identity()? != expected {
                return Err(io::Error::other("The directory changed before cleanup."));
            }
            let name = c_name(name)?;
            // SAFETY: the parent and name are live. Only an empty child can be removed.
            if unsafe { libc::unlinkat(self.file.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) }
                != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
        #[cfg(windows)]
        {
            windows::remove_directory(&self.file, name, &expected)
        }
    }

    pub(crate) fn remove_tree(&self, child: &Self) -> io::Result<()> {
        let mut entries = Vec::new();
        child
            .visit_entries(|name, directory| {
                entries.push((name.to_owned(), directory));
                Ok(())
            })
            .map_err(|e| io::Error::other(e.message))?;
        for (name, directory) in entries {
            if directory {
                child.remove_tree(&child.child(&name)?)?;
            } else {
                child.remove_file(&name)?;
            }
        }
        self.remove_child_directory(child)
    }

    pub(crate) fn create_new(&self, name: &str) -> io::Result<File> {
        #[cfg(unix)]
        {
            self.open_at(
                OsStr::new(name),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
            )
        }
        #[cfg(windows)]
        {
            windows::create(&self.file, OsStr::new(name))
        }
    }

    pub(super) fn rename_new(&self, source: &OsStr, to: &Self, target: &OsStr) -> io::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use std::os::fd::AsRawFd;
            let (source, target) = (c_name(source)?, c_name(target)?);
            let (from_fd, to_fd) = (self.file.as_raw_fd(), to.file.as_raw_fd());
            // SAFETY: both descriptors and both NUL-terminated names live across the rename.
            #[cfg(target_os = "linux")]
            let result = unsafe {
                libc::syscall(
                    libc::SYS_renameat2,
                    from_fd,
                    source.as_ptr(),
                    to_fd,
                    target.as_ptr(),
                    libc::RENAME_NOREPLACE,
                )
            };
            #[cfg(target_os = "macos")]
            let result = unsafe {
                libc::renameatx_np(
                    from_fd,
                    source.as_ptr(),
                    to_fd,
                    target.as_ptr(),
                    libc::RENAME_EXCL,
                )
            };
            if result == 0 {
                return Ok(());
            }
            let e = io::Error::last_os_error();
            if matches!(
                e.raw_os_error(),
                Some(libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP | libc::EXDEV)
            ) {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("Atomic no-replace rename is unavailable for these directories: {e}"),
                ));
            }
            Err(e)
        }
        #[cfg(windows)]
        {
            windows::rename_new(&self.file, source, &to.file, target)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            let _ = (source, to, target);
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Atomic no-replace rename is unavailable on this platform.",
            ))
        }
    }

    pub(super) fn stage(&self, bytes: &[u8], replacing: bool) -> super::Result<Staged<'_>> {
        let storage = self.unique_child(RECOVERY_PREFIX).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("Could not create a private recovery folder: {e}"),
            )
        })?;
        let name = OsStr::new(DRAFT_NAME);
        #[cfg(unix)]
        let file = {
            let _ = replacing;
            storage.open_at_with_mode(name, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, 0o600)
        };
        #[cfg(windows)]
        let file = windows::stage(&storage.file, name, replacing);
        let file = match file {
            Ok(file) => file,
            Err(e) => {
                let _ = self.remove_child_directory(&storage);
                return Err(io::Error::new(
                    e.kind(),
                    format!("Could not create a private staged file: {e}"),
                )
                .into());
            }
        };
        let mut staged = Staged {
            directory: self,
            storage,
            file: Some(file),
            revision: format!("{:x}", Sha256::digest(bytes)),
            published: false,
        };
        let file = staged.file.as_mut().unwrap();
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(staged)
    }

    pub(crate) fn write_snapshot(&self, name: &OsStr, bytes: &[u8]) -> super::Result<()> {
        if Path::new(name).file_name() != Some(name) {
            return Err(io::Error::other("Expected a single file name.").into());
        }
        match self.read_child(name) {
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        #[cfg(unix)]
        self.stage(bytes, false)?.publish_with(name, true)?;
        #[cfg(windows)]
        windows::write_snapshot(&self.file, name, bytes)?;
        Ok(())
    }

    pub(super) fn remove_file(&self, name: &OsStr) -> io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let name = c_name(name)?;
            // SAFETY: the parent and filename live across unlinkat.
            if unsafe { libc::unlinkat(self.file.as_raw_fd(), name.as_ptr(), 0) } == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }
        #[cfg(windows)]
        {
            windows::remove_file(&self.file, name)
        }
    }

    fn sweep_recovery(&self, keep: &Self) -> io::Result<()> {
        let keep_id = keep.identity()?;
        let mut names = Vec::new();
        self.visit_entries(|name, is_dir| {
            if is_dir && recovery_name(name) && !name.eq_ignore_ascii_case(RECOVERY_ARCHIVE) {
                names.push(name.to_owned());
            }
            Ok(())
        })
        .map_err(|e| io::Error::other(e.message))?;
        #[cfg(unix)]
        let mut untouched = Vec::new();
        for dir_name in names {
            let Ok(rec) = self.child(&dir_name) else {
                continue;
            };
            if rec.identity().is_ok_and(|id| id == keep_id) {
                continue;
            }
            let Ok(rev_file) = rec.read_child(OsStr::new(REVISION_NAME)) else {
                continue;
            };
            let mut entries = Vec::new();
            let mut saw_dir = false;
            let listed = rec.visit_entries(|entry, is_dir| {
                if entry != OsStr::new(REVISION_NAME) {
                    if is_dir {
                        saw_dir = true;
                    } else {
                        entries.push(entry.to_owned());
                    }
                }
                Ok(())
            });
            if listed.is_err() || saw_dir || entries.len() != 1 {
                continue;
            }
            let note_name = entries.pop().unwrap();
            if self.read_child(&note_name).is_err() {
                continue;
            }
            #[cfg(windows)]
            {
                let Ok(record) = serde_json::from_reader::<_, RecoveryRecord>(rev_file) else {
                    // Earlier markers lack the identity needed for safe automatic deletion.
                    continue;
                };
                rec.cleanup_recovery(&note_name, &record);
                let _ = self.remove_child_directory(&rec);
            }
            #[cfg(unix)]
            {
                let mut saved_rev = String::new();
                let mut rev_file = rev_file;
                if io::Read::read_to_string(&mut rev_file, &mut saved_rev).is_err() {
                    continue;
                }
                let Ok(current) = rec.read_child(&note_name).and_then(self::revision) else {
                    continue;
                };
                if current == saved_rev {
                    let modified = rec.file.metadata().and_then(|m| m.modified()).ok();
                    untouched.push((modified, dir_name, rec));
                }
            }
        }
        #[cfg(unix)]
        if untouched.len() > 3 {
            let name = OsStr::new(RECOVERY_ARCHIVE);
            let archive = match self.make_child(name, true) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => self.child(name)?,
                result => result?,
            };
            archive.check_private()?;
            self.sync()?;
            untouched.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
            // An editor may still hold the displaced inode. Rotation only changes its name.
            for (_, name, rec) in untouched.into_iter().skip(3) {
                let expected = rec.identity()?;
                if self
                    .child(&name)
                    .and_then(|current| current.identity())
                    .is_ok_and(|id| id == expected)
                {
                    self.rename_new(&name, &archive, &name)?;
                }
            }
            archive.sync()?;
            self.sync()?;
        }
        Ok(())
    }

    #[cfg(windows)]
    fn cleanup_recovery(&self, name: &OsStr, record: &RecoveryRecord) {
        if matches!(
            windows::remove_if_unshared(&self.file, name, &record.identity, &record.revision),
            Ok(true)
        ) {
            let _ = self.remove_file(OsStr::new(REVISION_NAME));
        }
    }

    #[cfg(unix)]
    fn open_at(&self, name: &OsStr, flags: i32) -> io::Result<File> {
        self.open_at_with_mode(name, flags, 0o666)
    }

    #[cfg(unix)]
    fn open_at_with_mode(&self, name: &OsStr, flags: i32, mode: libc::c_uint) -> io::Result<File> {
        use std::os::fd::{AsRawFd, FromRawFd};
        let name = c_name(name)?;
        // SAFETY: the parent and name live across openat. A successful fd is owned by File.
        let fd = unsafe {
            libc::openat(
                self.file.as_raw_fd(),
                name.as_ptr(),
                flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                mode,
            )
        };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(unsafe { File::from_raw_fd(fd) })
        }
    }
}

#[cfg(windows)]
#[derive(Serialize, Deserialize)]
struct RecoveryRecord {
    identity: DirectoryId,
    revision: String,
}

pub(super) struct Staged<'a> {
    directory: &'a Directory,
    storage: Directory,
    file: Option<File>,
    revision: String,
    published: bool,
}

impl Staged<'_> {
    pub(super) fn revision(&self) -> &str {
        &self.revision
    }

    fn verify(&self, directory: &Directory, name: &OsStr) -> io::Result<()> {
        let file = directory.read_child(name)?;
        if file_identity(&file)? != file_identity(self.file.as_ref().unwrap())?
            || revision(file)? != self.revision
        {
            return Err(io::Error::other(
                "The staged file changed before verification.",
            ));
        }
        Ok(())
    }

    pub(super) fn publish(&mut self, name: &OsStr) -> io::Result<()> {
        self.publish_with(name, false)
    }

    fn publish_with(&mut self, name: &OsStr, replace: bool) -> io::Result<()> {
        let draft = OsStr::new(DRAFT_NAME);
        self.verify(&self.storage, draft)?;
        #[cfg(unix)]
        {
            self.storage.sync()?;
            self.directory.sync()?;
            if replace {
                use std::os::fd::AsRawFd;
                let (draft, name) = (c_name(draft)?, c_name(name)?);
                // SAFETY: both directory descriptors and names live across renameat.
                if unsafe {
                    libc::renameat(
                        self.storage.file.as_raw_fd(),
                        draft.as_ptr(),
                        self.directory.file.as_raw_fd(),
                        name.as_ptr(),
                    )
                } != 0
                {
                    return Err(io::Error::last_os_error());
                }
            } else {
                self.storage.rename_new(draft, self.directory, name)?;
            }
        }
        #[cfg(windows)]
        windows::rename_open(
            self.file.as_ref().unwrap(),
            &self.directory.file,
            name,
            replace,
        )?;
        self.published = true;
        #[cfg(unix)]
        {
            self.directory.sync()?;
            self.storage.sync()?;
        }
        #[cfg(windows)]
        self.file.as_ref().unwrap().sync_all()?;
        self.verify(self.directory, name)
    }

    fn displace(&self, name: &OsStr) -> io::Result<()> {
        let storage_name = self.storage.path.file_name().unwrap();
        if self.directory.child(storage_name)?.identity()? != self.storage.identity()? {
            return Err(io::Error::other("The recovery directory changed."));
        }
        #[cfg(unix)]
        self.directory.sync()?;
        // The recovery directory exists before this rename. The original basename is its record.
        self.directory.rename_new(name, &self.storage, name)
    }

    pub(super) fn replace(&mut self, name: &OsStr, revision: &str) -> super::Result<()> {
        let parent = self.directory;
        let conflict = |message: &str| super::Error {
            kind: "conflict",
            message: message.into(),
        };
        // Move the actual directory entry aside. No later step overwrites a newly arrived file.
        match self.displace(name) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(conflict(
                    "The file was deleted on disk. Your draft is retained.",
                ));
            }
            Err(e) => return Err(e.into()),
        }
        #[cfg(windows)]
        let mut keep_recovery = false;
        let saved = (|| {
            let displaced = self.storage.read_child(name)?;
            if self::revision(&displaced)? != revision {
                return Err(conflict(
                    "The file changed while preparing the save. Your draft is retained.",
                ));
            }
            #[cfg(windows)]
            if note_encrypted(&displaced)? {
                return Err(super::encrypted_note());
            }
            let mut rev = self.storage.create_new(PENDING_REVISION)?;
            #[cfg(unix)]
            rev.write_all(revision.as_bytes())?;
            #[cfg(windows)]
            let (record, access) = {
                let record = RecoveryRecord {
                    identity: file_identity(&displaced)?,
                    revision: revision.into(),
                };
                serde_json::to_writer(&mut rev, &record).map_err(io::Error::other)?;
                let access = windows::Access::read(&displaced)?;
                access
                    .apply_and_verify(self.file.as_ref().unwrap(), true)
                    .map_err(|e| during(e, "copying the note's permissions to the draft"))?;
                (record, access)
            };
            #[cfg(unix)]
            let access = {
                let access = unix::Access::read(&displaced)?;
                access.apply_and_verify(self.file.as_ref().unwrap())?;
                access
            };
            rev.sync_all()?;
            drop(rev);
            #[cfg(all(test, target_os = "linux"))]
            tests::before_access_recheck(&displaced)?;
            #[cfg(unix)]
            if unix::Access::read(&displaced)? != access {
                return Err(conflict(
                    "The note's permissions changed during the save. Your draft is retained.",
                ));
            }
            #[cfg(windows)]
            access
                .verify(&displaced, access.is_protected())
                .map_err(|e| during(e, "rechecking the original note"))?;
            self.publish(name).map_err(|e| {
                if e.kind() == io::ErrorKind::AlreadyExists {
                    conflict("A new file appeared while saving. Your draft is retained.")
                } else {
                    e.into()
                }
            })?;
            #[cfg(windows)]
            if !access.is_protected() {
                let file = self.file.as_ref().unwrap();
                if let Err(error) = access
                    .apply_and_verify(file, false)
                    .map_err(|e| during(e, "restoring the folder's inherited permissions"))
                {
                    keep_recovery = true;
                    let secured = access
                        .apply_and_verify(file, true)
                        .or_else(|_| windows::protect_private(file));
                    match windows::rename_open(
                        file,
                        &self.storage.file,
                        OsStr::new(DRAFT_NAME),
                        false,
                    ) {
                        Ok(()) => self.published = false,
                        Err(withdrawal) => {
                            return Err(conflict(&format!(
                                "Could not restore the note after its ACL changed ({error}). Resecuring: {secured:?}. Withdrawal: {withdrawal}. The original is retained in {}.",
                                self.storage.path.join(name).display()
                            )));
                        }
                    }
                    return Err(error.into());
                }
            }
            self.storage.rename_new(
                OsStr::new(PENDING_REVISION),
                &self.storage,
                OsStr::new(REVISION_NAME),
            )?;
            #[cfg(unix)]
            self.storage.sync()?;
            drop(displaced);
            #[cfg(windows)]
            self.storage.cleanup_recovery(name, &record);
            Ok(())
        })();
        if let Err(e) = saved {
            if !self.published {
                if self.storage.rename_new(name, parent, name).is_err() {
                    return Err(conflict(&format!(
                        "{} The displaced file is retained in {}.",
                        e.message,
                        self.storage.path.join(name).display()
                    )));
                }
                #[cfg(windows)]
                if keep_recovery {
                    return Err(e);
                }
                let _ = self.storage.remove_file(OsStr::new(PENDING_REVISION));
                #[cfg(unix)]
                let _ = parent.sync().and_then(|_| self.storage.sync());
            }
            return Err(e);
        }
        let _ = parent.sweep_recovery(&self.storage);
        Ok(())
    }
}

impl Drop for Staged<'_> {
    fn drop(&mut self) {
        let file = self.file.take().unwrap();
        if !self.published {
            #[cfg(unix)]
            {
                let name = OsStr::new(DRAFT_NAME);
                let is_ours = self
                    .storage
                    .read_child(name)
                    .and_then(|entry| Ok(file_identity(&entry)? == file_identity(&file)?));
                if matches!(is_ours, Ok(true)) {
                    let _ = self.storage.remove_file(name);
                }
            }
            #[cfg(windows)]
            let _ = windows::delete_open(&file);
        }
        drop(file);
        let _ = self.directory.remove_child_directory(&self.storage);
    }
}

// Names the save step an error came from.
#[cfg(windows)]
fn during(error: io::Error, step: &str) -> io::Error {
    io::Error::new(error.kind(), format!("{error} (while {step})"))
}

fn file_identity(file: &File) -> io::Result<DirectoryId> {
    let metadata = file.metadata()?;
    #[cfg(unix)]
    let (volume, file) = {
        use std::os::unix::fs::MetadataExt;
        (metadata.dev(), metadata.ino())
    };
    #[cfg(windows)]
    let (volume, file) = {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the handle is open and info is writable for the duration of the call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        (
            u64::from(info.dwVolumeSerialNumber),
            u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
        )
    };
    Ok(DirectoryId {
        volume,
        file,
        created: metadata
            .created()
            .ok()
            .filter(|created| *created != std::time::SystemTime::UNIX_EPOCH),
        generation: None,
    })
}

#[cfg(unix)]
fn c_name(name: &OsStr) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    Ok(std::ffi::CString::new(name.as_bytes())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[cfg(unix)]
    std::thread_local! {
        static FAIL_SYNC_AFTER: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
        static TRACE_DRAFT_SYNC: std::cell::RefCell<Option<Vec<PathBuf>>> = const { std::cell::RefCell::new(None) };
        static FAIL_DRAFT_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    #[cfg(target_os = "linux")]
    std::thread_local! {
        static RESTRICT_DISPLACED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    #[cfg(target_os = "linux")]
    pub(super) fn before_access_recheck(file: &File) -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        if RESTRICT_DISPLACED.take() {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_access_change_during_save_restores_the_restricted_original() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("vault");
        fs::create_dir(&root).unwrap();
        let path = root.join("note.md");
        fs::write(&path, "Original shared note").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let mut app = super::super::Workspace::new(fixture.path().join("data"));
        app.select_vault(&root).unwrap();
        let note = app.open_note("note.md").unwrap();

        RESTRICT_DISPLACED.set(true);
        let result = app
            .save_note("note.md", "New text", &note.revision)
            .unwrap_err();
        assert_eq!(result.kind, "conflict");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read(path).unwrap(), b"Original shared note");
        assert_eq!(
            app.open_note("note.md").unwrap().draft.unwrap().text,
            "New text"
        );
    }

    #[cfg(unix)]
    pub(super) fn before_directory_sync(path: &Path) -> io::Result<()> {
        TRACE_DRAFT_SYNC.with(|trace| {
            if let Some(paths) = trace.borrow_mut().as_mut() {
                paths.push(path.to_owned());
            }
        });
        if path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == "drafts")
            && FAIL_DRAFT_SYNC.get()
        {
            return Err(io::Error::other("Synthetic draft directory sync failure"));
        }
        FAIL_SYNC_AFTER.with(|note| {
            if note.borrow().as_deref().is_some_and(|note| {
                note.parent() == Some(path)
                    && fs::read(note).is_ok_and(|bytes| bytes == b"New revision")
            }) {
                return Err(io::Error::other(
                    "Synthetic publication directory sync failure",
                ));
            }
            Ok(())
        })
    }

    #[cfg(unix)]
    #[test]
    fn a_draft_acknowledgement_requires_the_file_and_its_new_directory_entries_to_be_synced() {
        let fixture = tempfile::tempdir().unwrap();
        let parent = fixture.path().canonicalize().unwrap();
        let root = parent.join("vault");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("note.md"), "Disk copy").unwrap();
        let data = parent.join("data");
        let mut app = super::super::Workspace::new(data.clone());
        app.select_vault(&root).unwrap();
        let original = app.open_note("note.md").unwrap();

        FAIL_DRAFT_SYNC.set(true);
        let failed = app.put_draft("note.md", "Unsaved local version", &original);
        FAIL_DRAFT_SYNC.set(false);
        assert!(failed
            .unwrap_err()
            .message
            .contains("Synthetic draft directory sync failure"));

        TRACE_DRAFT_SYNC.set(Some(Vec::new()));
        app.put_draft("note.md", "Unsaved local version", &original)
            .unwrap();
        let synced = TRACE_DRAFT_SYNC.take().unwrap();
        let drafts = data.join("drafts");
        assert_eq!(synced[0].parent().unwrap(), drafts);
        assert_eq!(&synced[1..4], [drafts, data, parent.clone()]);
        assert_eq!(synced.last().unwrap(), parent.ancestors().last().unwrap());
        assert_eq!(
            app.open_note("note.md").unwrap().draft.unwrap().text,
            "Unsaved local version"
        );
        assert_eq!(fs::read(root.join("note.md")).unwrap(), b"Disk copy");
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_sync_failure_after_publication_keeps_the_app_data_draft() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap().join("vault");
        fs::create_dir(&root).unwrap();
        let note = root.join("note.md");
        fs::write(&note, "Original revision").unwrap();
        let mut app = super::super::Workspace::new(fixture.path().join("data"));
        app.select_vault(&root).unwrap();
        let original = app.open_note("note.md").unwrap();
        FAIL_SYNC_AFTER.with(|target| target.replace(Some(note.clone())));
        let failure = app.save_note("note.md", "New revision", &original.revision);
        FAIL_SYNC_AFTER.with(|target| target.replace(None));

        assert!(failure
            .unwrap_err()
            .message
            .contains("Synthetic publication directory sync failure"));
        assert_eq!(fs::read(&note).unwrap(), b"New revision");
        assert_eq!(
            app.open_note("note.md").unwrap().draft.unwrap().text,
            "New revision"
        );
        assert!(fs::read_dir(&root).unwrap().any(|entry| {
            fs::read(entry.unwrap().path().join("note.md"))
                .is_ok_and(|bytes| bytes == b"Original revision")
        }));
    }

    #[cfg(unix)]
    #[test]
    fn a_weak_identity_needs_the_original_live_handle_even_when_its_inode_matches() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap().join("selected");
        fs::create_dir(&root).unwrap();
        let selected = Directory::open(&root).unwrap();
        let weak = DirectoryApproval {
            id: DirectoryId {
                created: None,
                generation: None,
                ..selected.identity().unwrap()
            },
            pin: Some(Arc::new(selected)),
        };
        let reopened = Directory::open(&root).unwrap();
        assert!(weak.matches(&reopened).unwrap());
        let restored: DirectoryApproval =
            serde_json::from_slice(&serde_json::to_vec(&weak).unwrap()).unwrap();
        assert!(!restored.matches(&reopened).unwrap());
        drop(reopened);

        fs::remove_dir(&root).unwrap();
        fs::create_dir(&root).unwrap();
        assert!(!weak.matches(&Directory::open(&root).unwrap()).unwrap());
    }

    #[test]
    fn interruption_after_displacement_leaves_the_note_at_its_recovery_path() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let parent = Directory::open(&root).unwrap();
        let name = OsStr::new("Reviewed.md");
        fs::write(root.join(name), b"original").unwrap();
        let staged = parent.stage(b"draft", false).unwrap();
        let recovery = staged.storage.path().join(name);

        staged.displace(name).unwrap();
        drop(staged);
        assert!(!root.join(name).exists());
        assert_eq!(fs::read(&recovery).unwrap(), b"original");
        fs::rename(recovery, root.join(name)).unwrap();
        assert_eq!(fs::read(root.join(name)).unwrap(), b"original");
    }

    #[test]
    fn unverified_staged_bytes_are_refused_before_publication() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let parent = Directory::open(&root).unwrap();
        let mut staged = parent.stage(b"verified bytes", false).unwrap();
        staged
            .file
            .as_mut()
            .unwrap()
            .write_all(b"extra bytes")
            .unwrap();
        assert!(staged.publish(OsStr::new("note.md")).is_err());
        assert!(!root.join("note.md").exists());
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_leaves_a_file_it_did_not_stage_intact() {
        let fixture = tempfile::tempdir().unwrap();
        let parent = Directory::open(&fixture.path().canonicalize().unwrap()).unwrap();
        let mut staged = parent.stage(b"verified bytes", false).unwrap();
        let draft = staged.storage.path().join(DRAFT_NAME);
        let original = staged.storage.path().join("original");
        fs::rename(&draft, &original).unwrap();
        fs::write(&draft, b"verified bytes").unwrap();

        assert!(staged.publish(OsStr::new("note.md")).is_err());
        drop(staged);
        assert_eq!(fs::read(draft).unwrap(), b"verified bytes");
        assert_eq!(fs::read(original).unwrap(), b"verified bytes");
    }
}
