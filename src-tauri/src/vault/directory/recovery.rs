use super::{recovery_name, Directory, PENDING_REVISION, RECOVERY_ARCHIVE, REVISION_NAME};
use crate::vault::{RecoveryStorage, Result};
use std::{ffi::OsStr, io};

const LIMIT_BYTES: u64 = 128 * 1024 * 1024;
const LIMIT_REVISIONS: u64 = 512;

impl Directory {
    fn visit_recovery(&self, mut visit: impl FnMut(&Self, &Self) -> Result<()>) -> Result<()> {
        self.visit_entries(|name, directory| {
            if !directory || !recovery_name(name) {
                return Ok(());
            }
            let folder = self.child(name)?;
            folder.check_private()?;
            if name.eq_ignore_ascii_case(RECOVERY_ARCHIVE) {
                folder.visit_entries(|name, directory| {
                    if directory
                        && recovery_name(name)
                        && !name.eq_ignore_ascii_case(RECOVERY_ARCHIVE)
                    {
                        let revision = folder.child(name)?;
                        revision.check_private()?;
                        visit(&folder, &revision)?;
                    }
                    Ok(())
                })
            } else {
                visit(self, &folder)
            }
        })
    }

    pub(in crate::vault) fn recovery_storage(&self) -> Result<RecoveryStorage> {
        let mut storage = RecoveryStorage {
            bytes: 0,
            revisions: 0,
            limit_bytes: LIMIT_BYTES,
            limit_revisions: LIMIT_REVISIONS,
            can_discard: cfg!(target_os = "linux"),
        };
        self.visit_recovery(|_, folder| {
            folder.visit_entries(|name, directory| {
                if !directory && name != REVISION_NAME && name != PENDING_REVISION {
                    let stat = folder.recovery_file_size(name)?;
                    storage.bytes = storage.bytes.saturating_add(stat);
                    storage.revisions += 1;
                }
                Ok(())
            })
        })?;
        Ok(storage)
    }

    fn recovery_file_size(&self, name: &OsStr) -> io::Result<u64> {
        use std::os::fd::AsRawFd;
        let name = super::c_name(name)?;
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: the directory fd, filename and output struct are valid through fstatat.
        unsafe {
            if libc::fstatat(
                self.file.as_raw_fd(),
                name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            ) != 0
            {
                return Err(io::Error::last_os_error());
            }
            let stat = stat.assume_init();
            Ok(if stat.st_mode & libc::S_IFMT == libc::S_IFREG {
                stat.st_size as u64
            } else {
                0
            })
        }
    }

    pub(in crate::vault) fn check_recovery_space(&self, additional: u64) -> Result<()> {
        let storage = self.recovery_storage()?;
        if storage.revisions >= LIMIT_REVISIONS
            || storage.bytes.saturating_add(additional) > LIMIT_BYTES
        {
            return Err(crate::vault::Error {
                kind: "recovery_full",
                message: "Recovery storage for this folder is full. Your edits are in a recovery draft. Review the retained revisions before saving again.".into(),
            });
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(in crate::vault) fn discard_recovery(&self) -> Result<RecoveryStorage> {
        std::thread::scope(|scope| {
            std::thread::Builder::new()
                .spawn_scoped(scope, || {
                    block_lease_signal()?;
                    self.visit_recovery(|parent, folder| {
                        if self.discard_unchanged(folder)? {
                            folder.remove_file(OsStr::new(REVISION_NAME))?;
                            parent.remove_child_directory(folder)?;
                            parent.sync()?;
                        }
                        Ok(())
                    })?;
                    self.recovery_storage()
                })?
                .join()
                .map_err(|_| io::Error::other("Recovery disposal stopped."))?
        })
    }

    #[cfg(target_os = "linux")]
    fn discard_unchanged(&self, folder: &Self) -> Result<bool> {
        use std::{
            io::Read,
            os::{fd::AsRawFd, unix::fs::MetadataExt},
        };
        let Ok(marker) = folder.read_child(OsStr::new(REVISION_NAME)) else {
            return Ok(false);
        };
        let mut expected = String::new();
        marker.take(65).read_to_string(&mut expected)?;
        if expected.len() != 64 || !expected.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Ok(false);
        }
        let mut entries = Vec::new();
        folder.visit_entries(|name, _| {
            if name != REVISION_NAME {
                entries.push(name.to_owned());
            }
            Ok(())
        })?;
        let [name] = entries.as_slice() else {
            return Ok(false);
        };
        let live_identity = match self.read_child(name) {
            Ok(live) => Some(super::file_identity(&live)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(_) => return Ok(false),
        };
        let Ok(file) = folder.read_child(name) else {
            return Ok(false);
        };
        let identity = super::file_identity(&file)?;
        if live_identity.is_some_and(|live| live == identity)
            || file.metadata()?.nlink() != 1
            || !lease_write(&file)
        {
            return Ok(false);
        }
        if super::revision(&file)? != expected {
            return Ok(false);
        }
        let current = folder.open_at(name, libc::O_PATH)?;
        // SAFETY: file is open on this thread and the lease is released when it closes.
        if super::file_identity(&current)? != identity
            || unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLEASE) } != libc::F_WRLCK
        {
            return Ok(false);
        }
        folder.remove_file(name)?;
        Ok(true)
    }
}

#[cfg(target_os = "linux")]
fn block_lease_signal() -> io::Result<()> {
    let mut set = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
    // SAFETY: this worker owns its mask and exits with SIGIO blocked.
    let status = unsafe {
        libc::sigemptyset(set.as_mut_ptr());
        libc::sigaddset(set.as_mut_ptr(), libc::SIGIO);
        libc::pthread_sigmask(libc::SIG_BLOCK, set.as_ptr(), std::ptr::null_mut())
    };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status))
    }
}

#[cfg(target_os = "linux")]
fn lease_write(file: &std::fs::File) -> bool {
    use std::os::fd::AsRawFd;
    const F_SETOWN_EX: libc::c_int = 15;
    const F_OWNER_TID: libc::c_int = 0;
    // SAFETY: the array has the Linux f_owner_ex C layout, and file's fd is live.
    unsafe {
        let owner = [F_OWNER_TID, libc::gettid()];
        libc::fcntl(file.as_raw_fd(), F_SETOWN_EX, owner.as_ptr()) == 0
            && libc::fcntl(file.as_raw_fd(), libc::F_SETLEASE, libc::F_WRLCK) == 0
    }
}
