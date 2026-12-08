use std::{
    ffi::{c_void, OsStr, OsString},
    fs::{File, OpenOptions},
    io::{self, Write},
    mem::{offset_of, size_of},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle},
    },
    path::Path,
    ptr,
    sync::atomic::{AtomicU64, Ordering},
};
use windows_sys::Win32::{
    Foundation::{
        LocalFree, RtlNtStatusToDosError, ERROR_NO_MORE_FILES, ERROR_SHARING_VIOLATION, HANDLE,
        NTSTATUS, OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, UNICODE_STRING,
    },
    Security::{
        AclSizeInformation,
        Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SetSecurityInfo,
            SDDL_REVISION_1, SE_FILE_OBJECT,
        },
        EqualSid, GetAclInformation, GetSecurityDescriptorControl, GetSecurityDescriptorDacl, ACL,
        ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION,
        LABEL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
        UNPROTECTED_DACL_SECURITY_INFORMATION,
    },
    Storage::FileSystem::{
        FileDispositionInfo, FileFullDirectoryInfo, FileFullDirectoryRestartInfo, FileStandardInfo,
        GetFileInformationByHandleEx, SetFileInformationByHandle, DELETE, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_FULL_DIR_INFO, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_LIST_DIRECTORY,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FILE_STANDARD_INFO, FILE_TRAVERSE, READ_CONTROL, SYNCHRONIZE, WRITE_DAC, WRITE_OWNER,
    },
};

// Native handle-relative operations are outside the Win32 features used by this crate.
const FILE_OPEN: u32 = 1;
const FILE_CREATE: u32 = 2;
const FILE_DIRECTORY_FILE: u32 = 1;
const FILE_WRITE_THROUGH: u32 = 2;
const FILE_NON_DIRECTORY_FILE: u32 = 0x40;
const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x20;
const FILE_OPEN_REPARSE_POINT: u32 = 0x20_0000;
const FILE_RENAME_INFORMATION: i32 = 10;
const SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
const TRAVERSE: u32 = FILE_TRAVERSE | FILE_READ_ATTRIBUTES;

struct Descriptor(PSECURITY_DESCRIPTOR);

impl Descriptor {
    fn private(inheritable: bool) -> io::Result<Self> {
        // OW is the file owner's SID. Protect the ACL from the enclosing vault's inheritance.
        let sddl = if inheritable {
            "D:P(A;OICI;FA;;;OW)"
        } else {
            "D:P(A;;FA;;;OW)"
        };
        Self::from_sddl(sddl)
    }

    fn from_sddl(sddl: &str) -> io::Result<Self> {
        let wide: Vec<u16> = sddl.encode_utf16().chain([0]).collect();
        let mut descriptor = Self(ptr::null_mut());
        // SAFETY: the string is NUL-terminated and the output pointer is writable.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor.0,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(descriptor)
    }

    fn dacl(&self) -> io::Result<*mut ACL> {
        let mut dacl = ptr::null_mut();
        let mut present = 0;
        let mut defaulted = 0;
        // SAFETY: the descriptor is live and the outputs are writable.
        if unsafe { GetSecurityDescriptorDacl(self.0, &mut present, &mut dacl, &mut defaulted) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        if present == 0 || dacl.is_null() {
            return Err(io::Error::other(
                "Missing private Windows access control list.",
            ));
        }
        Ok(dacl)
    }

    fn check_private(&self, file: &File) -> io::Result<()> {
        let access = Access::read(file)?;
        if !access.protected || self.aces(self.dacl()?)? != access.descriptor.aces(access.dacl)? {
            return Err(io::Error::other(
                "Could not verify private Windows staging permissions.",
            ));
        }
        Ok(())
    }

    fn aces(&self, acl: *const ACL) -> io::Result<Option<&[u8]>> {
        if acl.is_null() {
            return Ok(None);
        }
        let mut sizes = ACL_SIZE_INFORMATION::default();
        // SAFETY: the ACL is in this live descriptor, and the size buffer is writable.
        if unsafe {
            GetAclInformation(
                acl,
                (&mut sizes as *mut ACL_SIZE_INFORMATION).cast(),
                size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let header = size_of::<ACL>();
        let bytes = (sizes.AclBytesInUse as usize)
            .checked_sub(header)
            .ok_or_else(|| io::Error::other("Invalid Windows access control list."))?;
        // SAFETY: GetAclInformation returned the initialized size, including the ACL header.
        Ok(Some(unsafe {
            std::slice::from_raw_parts(acl.cast::<u8>().add(header), bytes)
        }))
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: both security APIs allocate this descriptor with LocalAlloc.
        unsafe { LocalFree(self.0) };
    }
}

pub(super) struct Access {
    descriptor: Descriptor,
    owner: PSID,
    group: PSID,
    dacl: *mut ACL,
    label: *mut ACL,
    protected: bool,
}

impl Access {
    pub(super) fn read(file: &File) -> io::Result<Self> {
        let mut descriptor = Descriptor(ptr::null_mut());
        let mut owner = ptr::null_mut();
        let mut group = ptr::null_mut();
        let mut dacl = ptr::null_mut();
        let mut label = ptr::null_mut();
        // SAFETY: the handle and all output pointers remain live for the call.
        let result = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION
                    | GROUP_SECURITY_INFORMATION
                    | DACL_SECURITY_INFORMATION
                    | LABEL_SECURITY_INFORMATION,
                &mut owner,
                &mut group,
                &mut dacl,
                &mut label,
                &mut descriptor.0,
            )
        };
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result as i32));
        }
        let mut control = 0;
        let mut revision = 0;
        // SAFETY: GetSecurityInfo returned the live descriptor and the outputs are writable.
        if unsafe { GetSecurityDescriptorControl(descriptor.0, &mut control, &mut revision) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if owner.is_null() || group.is_null() {
            return Err(io::Error::other("The note has no Windows owner or group."));
        }
        Ok(Self {
            descriptor,
            owner,
            group,
            dacl,
            label,
            protected: control & SE_DACL_PROTECTED != 0,
        })
    }

    pub(super) fn is_protected(&self) -> bool {
        self.protected
    }

    pub(super) fn apply_and_verify(&self, staged: &File, protected: bool) -> io::Result<()> {
        let current = Access::read(staged)?;
        let mut flags = DACL_SECURITY_INFORMATION
            | if protected {
                PROTECTED_DACL_SECURITY_INFORMATION
            } else {
                UNPROTECTED_DACL_SECURITY_INFORMATION
            };
        if !self.same_owner(&current) {
            flags |= OWNER_SECURITY_INFORMATION;
        }
        if !self.same_group(&current) {
            flags |= GROUP_SECURITY_INFORMATION;
        }
        if !self.same_label(&current)? {
            flags |= LABEL_SECURITY_INFORMATION;
        }
        let mut protected_copy = if protected && !self.protected {
            self.protected_dacl()?
        } else {
            None
        };
        let dacl = protected_copy
            .as_mut()
            .map_or(self.dacl, |copy| copy.as_mut_ptr().cast());
        // SAFETY: the descriptor and any protected copy outlive this call.
        let result = unsafe {
            SetSecurityInfo(
                staged.as_raw_handle(),
                SE_FILE_OBJECT,
                flags,
                self.owner,
                self.group,
                dacl,
                self.label,
            )
        };
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result as i32));
        }
        #[cfg(test)]
        if !protected && tests::FAIL_INHERITANCE.take() {
            return Err(io::Error::other(
                "Synthetic inheritance verification failure",
            ));
        }
        self.verify(staged, protected)
    }

    fn protected_dacl(&self) -> io::Result<Option<Vec<u32>>> {
        let Some(aces) = effective_aces(self.descriptor.aces(self.dacl)?)? else {
            return Ok(None);
        };
        let length = size_of::<ACL>() + aces.len();
        let acl_size = u16::try_from(length).map_err(io::Error::other)?;
        let mut copy = vec![0u32; length.div_ceil(size_of::<u32>())];
        let header = copy.as_mut_ptr().cast::<ACL>();
        // SAFETY: copy is aligned and has space for the original header and all ACE bytes.
        unsafe {
            ptr::copy_nonoverlapping(self.dacl, header, 1);
            (*header).AclSize = acl_size;
            ptr::copy_nonoverlapping(aces.as_ptr(), header.add(1).cast::<u8>(), aces.len());
        }
        Ok(Some(copy))
    }

    pub(super) fn verify(&self, staged: &File, protected: bool) -> io::Result<()> {
        let actual = Access::read(staged)?;
        let expected_aces = self.descriptor.aces(self.dacl)?;
        let actual_aces = actual.descriptor.aces(actual.dacl)?;
        let same_dacl = distinct_aces(expected_aces)? == distinct_aces(actual_aces)?;
        let mut differs = Vec::new();
        if !self.same_owner(&actual) {
            differs.push("owner");
        }
        if !self.same_group(&actual) {
            differs.push("group");
        }
        if !self.same_label(&actual)? {
            differs.push("integrity label");
        }
        if protected != actual.protected {
            differs.push("inheritance");
        }
        if !same_dacl {
            differs.push("access entries");
        }
        if differs.is_empty() {
            return Ok(());
        }
        #[allow(unused_mut)]
        let mut message = format!(
            "Could not verify the note's Windows access control list ({} changed).",
            differs.join(", ")
        );
        #[cfg(test)]
        message.push_str(&format!(
            " Expected {} with protected {protected}, found {}.",
            self.sddl(),
            actual.sddl()
        ));
        Err(io::Error::other(message))
    }

    #[cfg(test)]
    fn sddl(&self) -> String {
        use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
        let mut text = ptr::null_mut();
        let mut length = 0;
        // SAFETY: the descriptor is live and both outputs are writable.
        if unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                self.descriptor.0,
                SDDL_REVISION_1,
                OWNER_SECURITY_INFORMATION
                    | GROUP_SECURITY_INFORMATION
                    | DACL_SECURITY_INFORMATION
                    | LABEL_SECURITY_INFORMATION,
                &mut text,
                &mut length,
            )
        } == 0
            || text.is_null()
        {
            return "an unreadable descriptor".into();
        }
        // SAFETY: Windows returned `length` UTF-16 units at `text`.
        let value =
            String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length as usize) });
        // SAFETY: the string was allocated with LocalAlloc.
        unsafe { LocalFree(text.cast()) };
        value.trim_end_matches('\0').to_owned()
    }

    fn same_owner(&self, other: &Self) -> bool {
        // SAFETY: both SIDs were returned by GetSecurityInfo and their descriptors are live.
        unsafe { EqualSid(self.owner, other.owner) != 0 }
    }

    fn same_group(&self, other: &Self) -> bool {
        // SAFETY: both SIDs were returned by GetSecurityInfo and their descriptors are live.
        unsafe { EqualSid(self.group, other.group) != 0 }
    }

    fn same_label(&self, other: &Self) -> io::Result<bool> {
        Ok(self.descriptor.aces(self.label)?.unwrap_or_default()
            == other.descriptor.aces(other.label)?.unwrap_or_default())
    }
}

fn effective_aces(aces: Option<&[u8]>) -> io::Result<Option<Vec<u8>>> {
    let Some(mut aces) = aces.map(<[u8]>::to_vec) else {
        return Ok(None);
    };
    let invalid = || io::Error::other("Invalid Windows access control entry.");
    let mut tail = aces.as_mut_slice();
    while !tail.is_empty() {
        let header = tail.first_chunk_mut::<4>().ok_or_else(invalid)?;
        let length = usize::from(u16::from_le_bytes([header[2], header[3]]));
        if length < header.len() {
            return Err(invalid());
        }
        // INHERITED_ACE describes provenance and can be cleared when protecting a DACL.
        header[1] &= !0x10;
        tail = tail.get_mut(length..).ok_or_else(invalid)?;
    }
    Ok(Some(aces))
}

// The entries that decide access, in order. Provenance is ignored, and an entry that repeats an
// earlier one changes nothing: restoring inheritance under a folder whose own entries were copied
// in without the inherited flag adds the same entries again, marked inherited.
fn distinct_aces(aces: Option<&[u8]>) -> io::Result<Option<Vec<Vec<u8>>>> {
    let Some(aces) = effective_aces(aces)? else {
        return Ok(None);
    };
    let mut distinct: Vec<Vec<u8>> = Vec::new();
    let mut tail = aces.as_slice();
    while let Some(header) = tail.first_chunk::<4>() {
        let length = usize::from(u16::from_le_bytes([header[2], header[3]]));
        let (ace, rest) = tail.split_at(length);
        if !distinct.iter().any(|seen| seen == ace) {
            distinct.push(ace.to_vec());
        }
        tail = rest;
    }
    Ok(Some(distinct))
}

pub(super) fn encrypted(file: &File) -> io::Result<bool> {
    let attributes = file.metadata()?.file_attributes();
    #[cfg(test)]
    let attributes = if tests::ENCRYPTED_FILE.with(|test| {
        test.borrow()
            .as_ref()
            .is_some_and(|identity| super::file_identity(file).is_ok_and(|id| &id == identity))
    }) {
        attributes | FILE_ATTRIBUTE_ENCRYPTED
    } else {
        attributes
    };
    Ok(attributes & FILE_ATTRIBUTE_ENCRYPTED != 0)
}

pub(super) fn link_count(file: &File) -> io::Result<u64> {
    // SAFETY: FILE_STANDARD_INFO is plain data; zeroed is a valid initial value.
    let mut info: FILE_STANDARD_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is live and the buffer is a writable FILE_STANDARD_INFO.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileStandardInfo,
            (&mut info as *mut FILE_STANDARD_INFO).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(u64::from(info.NumberOfLinks))
}

pub(super) fn protect_private(file: &File) -> io::Result<()> {
    let security = Descriptor::private(false)?;
    let dacl = security.dacl()?;
    // SAFETY: dacl points into the live descriptor and the file handle grants WRITE_DAC.
    let result = unsafe {
        SetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl,
            ptr::null_mut(),
        )
    };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result as i32));
    }
    security.check_private(file)
}

#[repr(C)]
struct ObjectAttributes {
    length: u32,
    root: HANDLE,
    name: *const UNICODE_STRING,
    attributes: u32,
    security_descriptor: *const c_void,
    security_quality_of_service: *const c_void,
}

#[link(name = "ntdll")]
extern "system" {
    fn NtCreateFile(
        file: *mut HANDLE,
        access: u32,
        object: *const ObjectAttributes,
        status: *mut [usize; 2],
        allocation_size: *const i64,
        attributes: u32,
        share: u32,
        disposition: u32,
        options: u32,
        ea: *const c_void,
        ea_length: u32,
    ) -> NTSTATUS;
    fn NtSetInformationFile(
        file: HANDLE,
        status: *mut [usize; 2],
        information: *const c_void,
        length: u32,
        class: i32,
    ) -> NTSTATUS;
}

fn wide_name(name: &OsStr) -> io::Result<Vec<u16>> {
    let wide = name.encode_wide().collect::<Vec<_>>();
    if wide.is_empty()
        || matches!(name.to_str(), Some("." | ".."))
        || wide.iter().any(|unit| matches!(*unit, 0 | 47 | 58 | 92))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a single file name.",
        ));
    }
    Ok(wide)
}

fn open_at(
    parent: &File,
    name: &OsStr,
    access: u32,
    disposition: u32,
    kind: u32,
    sharing: u32,
    security: Option<&Descriptor>,
) -> io::Result<File> {
    let mut wide = wide_name(name)?;
    let length = u16::try_from(wide.len() * 2)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "File name is too long."))?;
    let name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: wide.as_mut_ptr(),
    };
    let object = ObjectAttributes {
        length: size_of::<ObjectAttributes>() as u32,
        root: parent.as_raw_handle(),
        name: &name,
        attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        security_descriptor: security.map_or(ptr::null(), |descriptor| descriptor.0.cast_const()),
        security_quality_of_service: ptr::null(),
    };
    let mut handle = ptr::null_mut();
    let mut status = [0; 2];
    // SAFETY: all pointers and the root handle stay valid during this synchronous open.
    let result = unsafe {
        NtCreateFile(
            &mut handle,
            access | SYNCHRONIZE,
            &object,
            &mut status,
            ptr::null(),
            FILE_ATTRIBUTE_NORMAL,
            sharing,
            disposition,
            kind | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT,
            ptr::null(),
            0,
        )
    };
    if result < 0 {
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(result) } as i32,
        ));
    }
    // SAFETY: successful NtCreateFile transfers ownership of the returned handle.
    let file = unsafe { File::from_raw_handle(handle) };
    if super::super::linked(&file.metadata()?) {
        return Err(io::Error::other(
            "Junctions and symbolic links are excluded.",
        ));
    }
    Ok(file)
}

pub(super) fn root(path: &Path) -> io::Result<File> {
    let open = |access| {
        OpenOptions::new()
            .access_mode(access)
            .share_mode(SHARE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    };
    let file = with_listing(open)?;
    let metadata = file.metadata()?;
    if !metadata.is_dir() || super::super::linked(&metadata) {
        return Err(io::Error::other(
            "Expected a directory without links or junctions.",
        ));
    }
    Ok(file)
}

pub(super) fn directory(
    parent: &File,
    name: &OsStr,
    create: bool,
    private: bool,
) -> io::Result<File> {
    let security = private.then(|| Descriptor::private(true)).transpose()?;
    let file = with_listing(|access| {
        open_at(
            parent,
            name,
            access | if private { READ_CONTROL | DELETE } else { 0 },
            if create { FILE_CREATE } else { FILE_OPEN },
            FILE_DIRECTORY_FILE | if private { FILE_WRITE_THROUGH } else { 0 },
            SHARE,
            security.as_ref(),
        )
    })?;
    let Some(security) = security else {
        return Ok(file);
    };
    require_private(&security, &file)?;
    // A rename into a directory opens it as the target without sharing delete access, so a handle
    // that holds DELETE would refuse every move into this folder. Keep a handle without it.
    let kept = with_listing(|access| {
        open_at(
            parent,
            name,
            access | READ_CONTROL,
            FILE_OPEN,
            FILE_DIRECTORY_FILE | FILE_WRITE_THROUGH,
            SHARE,
            None,
        )
    })?;
    if super::file_identity(&kept)? != super::file_identity(&file)? {
        return Err(io::Error::other(
            "The private recovery folder changed while it was opened.",
        ));
    }
    Ok(kept)
}

fn with_listing(open: impl Fn(u32) -> io::Result<File>) -> io::Result<File> {
    match open(TRAVERSE | FILE_LIST_DIRECTORY) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => open(TRAVERSE),
        result => result,
    }
}

pub(super) fn read(parent: &File, name: &OsStr) -> io::Result<File> {
    open_at(
        parent,
        name,
        FILE_GENERIC_READ,
        FILE_OPEN,
        FILE_NON_DIRECTORY_FILE,
        SHARE,
        None,
    )
}

pub(super) fn create(parent: &File, name: &OsStr) -> io::Result<File> {
    open_at(
        parent,
        name,
        FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES,
        FILE_CREATE,
        FILE_NON_DIRECTORY_FILE,
        SHARE,
        None,
    )
}

pub(super) fn stage(parent: &File, name: &OsStr, replacing: bool) -> io::Result<File> {
    let security = Descriptor::private(false)?;
    let file = open_at(
        parent,
        name,
        FILE_GENERIC_WRITE
            | FILE_READ_ATTRIBUTES
            | READ_CONTROL
            | DELETE
            | if replacing {
                WRITE_DAC | WRITE_OWNER
            } else {
                0
            },
        FILE_CREATE,
        FILE_NON_DIRECTORY_FILE | FILE_WRITE_THROUGH,
        FILE_SHARE_READ,
        Some(&security),
    )?;
    require_private(&security, &file)?;
    Ok(file)
}

pub(super) fn write_snapshot(parent: &File, name: &OsStr, bytes: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut file = loop {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let temporary = format!(".tezcatl-snapshot-{}-{id}", std::process::id());
        // The app-data directory already controls access to these redacted bytes.
        match open_at(
            parent,
            OsStr::new(&temporary),
            FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES | DELETE,
            FILE_CREATE,
            FILE_NON_DIRECTORY_FILE | FILE_WRITE_THROUGH,
            FILE_SHARE_READ,
            None,
        ) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            result => break result?,
        }
    };
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        rename_open(&file, parent, name, true)
    })();
    if result.is_err() {
        let _ = delete_open(&file);
    }
    result
}

fn require_private(security: &Descriptor, file: &File) -> io::Result<()> {
    security.check_private(file).inspect_err(|_| {
        let _ = delete_open(file);
    })
}

pub(super) fn rename_new(from: &File, source: &OsStr, to: &File, target: &OsStr) -> io::Result<()> {
    let file = open_at(
        from,
        source,
        DELETE | FILE_READ_ATTRIBUTES,
        FILE_OPEN,
        FILE_NON_DIRECTORY_FILE | FILE_WRITE_THROUGH,
        FILE_SHARE_READ,
        None,
    )?;
    rename_open(&file, to, target, false)
}

pub(super) fn rename_open(file: &File, to: &File, target: &OsStr, replace: bool) -> io::Result<()> {
    #[repr(C)]
    struct Rename {
        flags: u32,
        root: HANDLE,
        length: u32,
        name: [u16; 256],
    }
    let target = wide_name(target)?;
    if target.len() >= 256 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "File name is too long.",
        ));
    }
    let mut rename = Rename {
        flags: u32::from(replace),
        root: to.as_raw_handle(),
        length: (target.len() * 2) as u32,
        name: [0; 256],
    };
    rename.name[..target.len()].copy_from_slice(&target);
    let mut status = [0; 2];
    // SAFETY: Rename has the FILE_RENAME_INFORMATION layout and both handles are live.
    let result = unsafe {
        NtSetInformationFile(
            file.as_raw_handle(),
            &mut status,
            (&rename as *const Rename).cast(),
            size_of::<Rename>() as u32,
            FILE_RENAME_INFORMATION,
        )
    };
    if result < 0 {
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(result) } as i32,
        ));
    }
    Ok(())
}

pub(super) fn remove_file(parent: &File, name: &OsStr) -> io::Result<()> {
    let file = open_at(
        parent,
        name,
        DELETE | FILE_READ_ATTRIBUTES,
        FILE_OPEN,
        FILE_NON_DIRECTORY_FILE,
        SHARE,
        None,
    )?;
    delete_open(&file)
}

pub(super) fn remove_directory(
    parent: &File,
    name: &OsStr,
    expected: &crate::vault::DirectoryId,
) -> io::Result<()> {
    let file = open_at(
        parent,
        name,
        DELETE | FILE_READ_ATTRIBUTES,
        FILE_OPEN,
        FILE_DIRECTORY_FILE,
        SHARE,
        None,
    )?;
    if &super::file_identity(&file)? != expected {
        return Err(io::Error::other("The directory changed before cleanup."));
    }
    delete_open(&file)
}

pub(super) fn delete_open(file: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the file handle and disposition buffer are valid through the call.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&info as *const FILE_DISPOSITION_INFO).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(super) fn remove_if_unshared(
    parent: &File,
    name: &OsStr,
    expected: &super::DirectoryId,
    revision: &str,
) -> io::Result<bool> {
    let file = match open_at(
        parent,
        name,
        DELETE | FILE_GENERIC_READ,
        FILE_OPEN,
        FILE_NON_DIRECTORY_FILE,
        0,
        None,
    ) {
        Ok(file) => file,
        Err(e)
            if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32)
                || e.kind() == io::ErrorKind::NotFound =>
        {
            return Ok(false)
        }
        Err(e) => return Err(e),
    };
    if &super::file_identity(&file)? != expected || super::revision(&file)? != revision {
        return Ok(false);
    }
    delete_open(&file)?;
    Ok(true)
}

pub(super) fn visit_entries(
    directory: &File,
    mut visit: impl FnMut(&OsStr, bool) -> crate::vault::Result<()>,
) -> crate::vault::Result<()> {
    let mut buffer = vec![0u64; 4096];
    let bytes = size_of::<u64>() * buffer.len();
    let mut class = FileFullDirectoryRestartInfo;
    loop {
        // SAFETY: the buffer is writable and aligned for FILE_FULL_DIR_INFO.
        if unsafe {
            GetFileInformationByHandleEx(
                directory.as_raw_handle(),
                class,
                buffer.as_mut_ptr().cast(),
                bytes as u32,
            )
        } == 0
        {
            let err = io::Error::last_os_error();
            return if err.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                Ok(())
            } else {
                Err(err.into())
            };
        }
        class = FileFullDirectoryInfo;
        let mut offset = 0;
        loop {
            let name_start = offset + offset_of!(FILE_FULL_DIR_INFO, FileName);
            if name_start + 2 > bytes {
                return Err(io::Error::other("Invalid directory entry.").into());
            }
            // SAFETY: the OS fills aligned records, and the entry header fits the buffer.
            let entry = unsafe {
                buffer
                    .as_ptr()
                    .cast::<u8>()
                    .add(offset)
                    .cast::<FILE_FULL_DIR_INFO>()
            };
            let (next, attributes, length) = unsafe {
                (
                    (*entry).NextEntryOffset as usize,
                    (*entry).FileAttributes,
                    (*entry).FileNameLength as usize,
                )
            };
            if length % 2 != 0 || length > bytes - name_start {
                return Err(io::Error::other("Invalid directory entry name.").into());
            }
            if attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
                // SAFETY: the name is UTF-16 units inside the initialized buffer.
                let name = unsafe {
                    std::slice::from_raw_parts(
                        buffer.as_ptr().cast::<u8>().add(name_start).cast::<u16>(),
                        length / 2,
                    )
                };
                let name = OsString::from_wide(name);
                if name != "." && name != ".." {
                    visit(&name, attributes & FILE_ATTRIBUTE_DIRECTORY != 0)?;
                }
            }
            if next == 0 {
                break;
            }
            if next < size_of::<FILE_FULL_DIR_INFO>() || next % 8 != 0 || next > bytes - offset {
                return Err(io::Error::other("Invalid directory entry offset.").into());
            }
            offset += next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    std::thread_local! {
        pub(super) static FAIL_INHERITANCE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        pub(super) static ENCRYPTED_FILE: std::cell::RefCell<Option<super::super::DirectoryId>> = const { std::cell::RefCell::new(None) };
    }

    #[test]
    fn an_inheritance_verification_failure_restores_the_original_and_keeps_recovery() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("vault");
        let note = root.join("note.md");
        fs::create_dir(&root).unwrap();
        fs::write(&note, "Original shared note").unwrap();
        let original = File::open(&note).unwrap();
        let expected = Access::read(&original).unwrap();
        assert!(!expected.is_protected());
        let id = super::super::file_identity(&original).unwrap();
        drop(original);

        let mut app = crate::vault::Workspace::new(fixture.path().join("data"));
        app.select_vault(&root).unwrap();
        let base = app.open_note("note.md").unwrap();
        FAIL_INHERITANCE.set(true);
        let failure = app
            .save_note("note.md", "Replacement text", &base.revision)
            .unwrap_err();
        assert!(failure
            .message
            .contains("Synthetic inheritance verification failure"));

        let restored = File::open(&note).unwrap();
        assert!(super::super::file_identity(&restored).unwrap() == id);
        expected.verify(&restored, false).unwrap();
        assert_eq!(fs::read(&note).unwrap(), b"Original shared note");
        assert_eq!(
            app.open_note("note.md").unwrap().draft.unwrap().text,
            "Replacement text"
        );
        assert!(fs::read_dir(&root).unwrap().any(|entry| {
            let marker = entry.unwrap().path().join(super::super::PENDING_REVISION);
            fs::read(marker)
                .ok()
                .and_then(|bytes| {
                    serde_json::from_slice::<super::super::RecoveryRecord>(&bytes).ok()
                })
                .is_some_and(|record| record.identity == id && record.revision == base.revision)
        }));
    }

    #[test]
    fn an_encrypted_note_is_read_only_and_does_not_create_a_plaintext_draft() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("vault");
        fs::create_dir(&root).unwrap();
        let path = root.join("note.md");
        fs::write(&path, "Encrypted fixture text").unwrap();
        let data = fixture.path().join("data");
        let mut app = crate::vault::Workspace::new(data.clone());
        app.select_vault(&root).unwrap();
        let before_encryption = app.open_note("note.md").unwrap();
        let identity = super::super::file_identity(&File::open(&path).unwrap()).unwrap();
        ENCRYPTED_FILE.set(Some(identity));
        assert!(app.open_note("note.md").unwrap().read_only);
        assert_eq!(
            app.put_draft("note.md", "New text", &before_encryption)
                .unwrap_err()
                .kind,
            "read_only"
        );
        assert_eq!(
            app.save_note("note.md", "New text", &before_encryption.revision)
                .unwrap_err()
                .kind,
            "read_only"
        );
        ENCRYPTED_FILE.set(None);
        assert!(!data.join("drafts").exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        assert_eq!(fs::read(path).unwrap(), b"Encrypted fixture text");
    }

    fn apply_dacl(file: &File, descriptor: &Descriptor) {
        let dacl = descriptor.dacl().unwrap();
        // SAFETY: dacl points into the live security descriptor.
        assert_eq!(
            unsafe {
                SetSecurityInfo(
                    file.as_raw_handle(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    dacl,
                    ptr::null(),
                )
            },
            0
        );
    }

    #[test]
    fn a_restricted_note_keeps_its_access_and_staging_is_private_in_a_shared_vault() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap().join("vault");
        fs::create_dir(&root).unwrap();
        let directory = OpenOptions::new()
            .access_mode(READ_CONTROL | WRITE_DAC)
            .share_mode(SHARE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&root)
            .unwrap();
        apply_dacl(
            &directory,
            &Descriptor::from_sddl("D:P(A;OICI;FA;;;OW)(A;OICI;FR;;;WD)").unwrap(),
        );
        let note = root.join("note.md");
        fs::write(&note, "Original text").unwrap();
        let original = OpenOptions::new()
            .access_mode(READ_CONTROL | WRITE_DAC)
            .share_mode(SHARE)
            .open(&note)
            .unwrap();
        apply_dacl(
            &original,
            &Descriptor::from_sddl("D:P(D;;FR;;;AN)(A;;FA;;;OW)").unwrap(),
        );
        let expected = Access::read(&original).unwrap();
        drop(original);

        let parent = super::super::Directory::open(&root).unwrap();
        let staged = parent.stage(b"Private staged text", false).unwrap();
        let staging_directory = OpenOptions::new()
            .access_mode(READ_CONTROL)
            .share_mode(SHARE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(staged.storage.path())
            .unwrap();
        for access in [
            Access::read(&staging_directory).unwrap(),
            Access::read(staged.file.as_ref().unwrap()).unwrap(),
        ] {
            assert!(access.protected);
            // SAFETY: Windows returned a live DACL with this descriptor.
            assert_eq!(unsafe { access.dacl.as_ref() }.unwrap().AceCount, 1);
        }
        drop(staging_directory);
        drop(staged);

        let mut app = crate::vault::Workspace::new(fixture.path().join("data"));
        app.select_vault(&root).unwrap();
        let base = app.open_note("note.md").unwrap();
        app.save_note("note.md", "New text", &base.revision)
            .unwrap();
        let saved = Access::read(&File::open(&note).unwrap()).unwrap();
        assert!(saved.protected);
        assert!(saved.same_owner(&expected));
        assert_eq!(
            saved.descriptor.aces(saved.dacl).unwrap(),
            expected.descriptor.aces(expected.dacl).unwrap()
        );
        assert_eq!(fs::read(note).unwrap(), b"New text");

        let shared_note = root.join("shared.md");
        fs::write(&shared_note, "Shared text").unwrap();
        let expected_shared = Access::read(&File::open(&shared_note).unwrap()).unwrap();
        assert!(!expected_shared.protected);
        let shared_base = app.open_note("shared.md").unwrap();
        app.save_note("shared.md", "Updated shared text", &shared_base.revision)
            .unwrap();
        let saved_shared = Access::read(&File::open(&shared_note).unwrap()).unwrap();
        assert!(!saved_shared.protected);
        assert!(saved_shared.same_owner(&expected_shared));
        assert_eq!(
            saved_shared.descriptor.aces(saved_shared.dacl).unwrap(),
            expected_shared
                .descriptor
                .aces(expected_shared.dacl)
                .unwrap()
        );
        assert_eq!(fs::read(shared_note).unwrap(), b"Updated shared text");
    }

    #[test]
    fn exclusive_cleanup_checks_both_identity_and_revision_before_deleting() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let parent = super::super::Directory::open(&root).unwrap();
        let name = OsStr::new("note.md");
        let note = root.join(name);
        fs::write(&note, "Recorded revision").unwrap();
        let original = parent.read_child(name).unwrap();
        let id = super::super::file_identity(&original).unwrap();
        let revision = super::super::revision(&original).unwrap();
        assert!(!remove_if_unshared(&parent.file, name, &id, &revision).unwrap());
        drop(original);

        fs::write(&note, "A later edit").unwrap();
        assert!(!remove_if_unshared(&parent.file, name, &id, &revision).unwrap());
        assert_eq!(fs::read(&note).unwrap(), b"A later edit");

        let original = root.join("displaced.md");
        fs::rename(&note, &original).unwrap();
        fs::write(&note, "Recorded revision").unwrap();
        assert!(!remove_if_unshared(&parent.file, name, &id, &revision).unwrap());
        assert_eq!(fs::read(&note).unwrap(), b"Recorded revision");

        fs::remove_file(&note).unwrap();
        fs::rename(&original, &note).unwrap();
        fs::write(&note, "Recorded revision").unwrap();
        assert!(remove_if_unshared(&parent.file, name, &id, &revision).unwrap());
        assert!(!note.exists());
    }
}
