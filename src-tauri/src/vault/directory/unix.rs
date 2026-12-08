use std::{
    fs::{File, Permissions},
    io,
    os::{
        fd::{AsRawFd, RawFd},
        unix::fs::{MetadataExt, PermissionsExt},
    },
};

#[derive(PartialEq, Eq)]
pub(super) struct Access {
    owner: u32,
    group: u32,
    mode: u32,
    acl: Option<Vec<u8>>,
}

impl Access {
    pub(super) fn read(file: &File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        Ok(Self {
            owner: metadata.uid(),
            group: metadata.gid(),
            mode: metadata.mode() & 0o7777,
            acl: read_acl(file.as_raw_fd())?,
        })
    }

    pub(super) fn apply_and_verify(&self, file: &File) -> io::Result<()> {
        let current = Self::read(file)?;
        let fd = file.as_raw_fd();
        if (current.owner, current.group) != (self.owner, self.group) {
            let owner = if self.owner == current.owner {
                !0
            } else {
                self.owner
            };
            let group = if self.group == current.group {
                !0
            } else {
                self.group
            };
            // SAFETY: fd is valid and stays open throughout the call.
            if unsafe { libc::fchown(fd, owner, group) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        file.set_permissions(Permissions::from_mode(self.mode))?;
        if read_acl(fd)? != self.acl {
            set_acl(fd, self.acl.as_deref())?;
        }
        if Self::read(file)? != *self {
            return Err(io::Error::other(
                "Could not verify the note's Unix ownership, mode and access ACL.",
            ));
        }
        file.sync_all()
    }
}

#[cfg(target_os = "linux")]
const ACCESS_ACL: &std::ffi::CStr = c"system.posix_acl_access";

#[cfg(target_os = "linux")]
fn read_acl(fd: RawFd) -> io::Result<Option<Vec<u8>>> {
    // SAFETY: a null buffer with length zero requests the attribute size.
    let size = unsafe { libc::fgetxattr(fd, ACCESS_ACL.as_ptr(), std::ptr::null_mut(), 0) };
    if size < 0 {
        let error = io::Error::last_os_error();
        return if matches!(error.raw_os_error(), Some(libc::ENODATA | libc::EOPNOTSUPP)) {
            Ok(None)
        } else {
            Err(error)
        };
    }
    let mut bytes = vec![0; size as usize];
    // SAFETY: bytes has the size passed to fgetxattr and the descriptor remains open.
    let size = unsafe {
        libc::fgetxattr(
            fd,
            ACCESS_ACL.as_ptr(),
            bytes.as_mut_ptr().cast(),
            bytes.len(),
        )
    };
    if size < 0 {
        return Err(io::Error::last_os_error());
    }
    if size as usize != bytes.len() {
        return Err(io::Error::other(
            "The access ACL changed while it was read.",
        ));
    }
    Ok(Some(bytes))
}

#[cfg(target_os = "linux")]
fn set_acl(fd: RawFd, bytes: Option<&[u8]>) -> io::Result<()> {
    // SAFETY: the descriptor and any ACL buffer are live through the call.
    let result = unsafe {
        match bytes {
            Some(bytes) => libc::fsetxattr(
                fd,
                ACCESS_ACL.as_ptr(),
                bytes.as_ptr().cast(),
                bytes.len(),
                0,
            ),
            None => libc::fremovexattr(fd, ACCESS_ACL.as_ptr()),
        }
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "macos")]
use macos::{read_acl, set_acl};

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use std::ffi::{c_char, c_int, c_void, CStr};

    unsafe extern "C" {
        fn acl_get_fd(fd: RawFd) -> *mut c_void;
        fn acl_to_text(acl: *mut c_void, len: *mut libc::ssize_t) -> *mut c_char;
        fn acl_from_text(text: *const c_char) -> *mut c_void;
        fn acl_init(count: c_int) -> *mut c_void;
        fn acl_set_fd(fd: RawFd, acl: *mut c_void) -> c_int;
        fn acl_free(object: *mut c_void) -> c_int;
    }

    pub(super) fn read_acl(fd: RawFd) -> io::Result<Option<Vec<u8>>> {
        // SAFETY: the fd remains open. Any returned ACL and string are owned by this call.
        unsafe {
            let acl = acl_get_fd(fd);
            if acl.is_null() {
                let error = io::Error::last_os_error();
                return if matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ENOTSUP)) {
                    Ok(None)
                } else {
                    Err(error)
                };
            }
            let text = acl_to_text(acl, std::ptr::null_mut());
            let error = io::Error::last_os_error();
            acl_free(acl);
            if text.is_null() {
                return Err(error);
            }
            let bytes = CStr::from_ptr(text).to_bytes_with_nul().to_vec();
            acl_free(text.cast());
            Ok((bytes != b"!#acl 1\n\0").then_some(bytes))
        }
    }

    pub(super) fn set_acl(fd: RawFd, bytes: Option<&[u8]>) -> io::Result<()> {
        // SAFETY: fd is open and any text was returned by acl_to_text with a NUL terminator.
        unsafe {
            let acl = match bytes {
                Some(bytes) => acl_from_text(bytes.as_ptr().cast()),
                None => acl_init(0),
            };
            if acl.is_null() {
                return Err(io::Error::last_os_error());
            }
            let status = acl_set_fd(fd, acl);
            let error = io::Error::last_os_error();
            acl_free(acl);
            if status == 0 {
                Ok(())
            } else {
                Err(error)
            }
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn read_acl(_: RawFd) -> io::Result<Option<Vec<u8>>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Cannot read access ACLs on this platform.",
    ))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn set_acl(_: RawFd, _: Option<&[u8]>) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Cannot set access ACLs on this platform.",
    ))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_save_retains_the_displaced_files_owner_group_mode_and_acl() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("vault");
        fs::create_dir(&root).unwrap();
        let note = root.join("note.md");
        fs::write(&note, "Shared fixture").unwrap();
        let original = File::open(&note).unwrap();
        let owning_group = original.metadata().unwrap().gid();
        let mut acl = 2u32.to_le_bytes().to_vec();
        for (tag, perms, id) in [
            (1u16, 6u16, u32::MAX),
            (4, 0, u32::MAX),
            (8, 4, owning_group ^ 1),
            (16, 4, u32::MAX),
            (32, 0, u32::MAX),
        ] {
            acl.extend(tag.to_le_bytes());
            acl.extend(perms.to_le_bytes());
            acl.extend(id.to_le_bytes());
        }
        let mut app = crate::vault::Workspace::new(fixture.path().join("data"));
        app.select_vault(&root).unwrap();
        let base = app.open_note("note.md").unwrap();
        set_acl(original.as_raw_fd(), Some(&acl)).unwrap();
        let expected = original.metadata().unwrap();
        assert_eq!(expected.mode() & 0o777, 0o640);

        app.save_note("note.md", "Updated shared fixture", &base.revision)
            .unwrap();
        let replacement = File::open(&note).unwrap();
        let saved = replacement.metadata().unwrap();
        assert_ne!(expected.ino(), saved.ino());
        assert_eq!(
            (saved.uid(), saved.gid(), saved.mode()),
            (expected.uid(), expected.gid(), expected.mode())
        );
        assert_eq!(read_acl(replacement.as_raw_fd()).unwrap(), Some(acl));
        assert_eq!(fs::read(note).unwrap(), b"Updated shared fixture");
    }
}
