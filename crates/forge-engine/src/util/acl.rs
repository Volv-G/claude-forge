//! Who may read a file: restrict a secret file to the current account (plus SYSTEM and Administrators) and check
//! that nobody else can read it. Windows: the file's DACL; elsewhere: the mode bits.

use std::io;
use std::path::Path;

/// Give `path` a protected DACL (nothing inherited) with full control for the current account, SYSTEM and
/// Administrators only. Elsewhere: mode 0600.
pub fn restrict_to_owner(path: &Path) -> io::Result<()> {
    imp::restrict_to_owner(path)
}

/// Create a new file (it must not exist) that is restricted from the start: the protected DACL of
/// [`restrict_to_owner`] is part of the create call, so there is no moment in which the file has the inherited DACL of
/// its folder. Elsewhere: created with mode 0600.
pub fn create_private(path: &Path) -> io::Result<std::fs::File> {
    imp::create_private(path)
}

/// Who besides the current account, SYSTEM and Administrators can read `path`: SIDs or SDDL aliases (`WD` =
/// Everyone, `BU` = Users, …); empty when nobody else can. Elsewhere: `group`/`other` from the mode bits.
pub fn other_readers(path: &Path) -> io::Result<Vec<String>> {
    imp::other_readers(path)
}

/// The trustees of the allow ACEs in an SDDL DACL (`D:P(A;;FA;;;SY)…`) that grant read access to the object itself,
/// except SYSTEM, Administrators and `me` (a SID string). Inherit-only ACEs are skipped.
pub fn readers_in_sddl(sddl: &str, me: &str) -> Vec<String> {
    let mut out = vec![];
    for ace in sddl.split('(').skip(1) {
        let ace = ace.split(')').next().unwrap_or("");
        let f: Vec<&str> = ace.split(';').collect();
        if f.len() < 6 {
            continue;
        }
        let (kind, flags, rights, sid) = (f[0], f[1], f[2], f[5]);
        if !matches!(kind, "A" | "OA" | "XA") || flags.contains("IO") {
            continue;
        }
        if !grants_read(rights) {
            continue;
        }
        let allowed = matches!(sid, "SY" | "BA" | "S-1-5-18" | "S-1-5-32-544")
            || sid.eq_ignore_ascii_case(me);
        if !allowed && !out.iter().any(|s: &String| s == sid) {
            out.push(sid.to_string());
        }
    }
    out
}

/// Does an SDDL rights field include reading the file's data?
fn grants_read(rights: &str) -> bool {
    if let Some(hex) = rights
        .strip_prefix("0x")
        .or_else(|| rights.strip_prefix("0X"))
    {
        // FILE_READ_DATA, GENERIC_ALL, GENERIC_READ.
        return u32::from_str_radix(hex, 16)
            .is_ok_and(|m| m & (0x1 | 0x1000_0000 | 0x8000_0000) != 0);
    }
    let b = rights.as_bytes();
    // FA/FR (file all/read), GA/GR (generic), CC (bit 0x1, which is FILE_READ_DATA on files).
    b.chunks(2)
        .any(|c| matches!(c, b"FA" | b"FR" | b"GA" | b"GR" | b"CC"))
}

#[cfg(windows)]
mod imp {
    use super::readers_in_sddl;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, ERROR_SUCCESS, HANDLE};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
        ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
        SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        GetSecurityDescriptorDacl, GetTokenInformation, TokenUser, ACL, DACL_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    /// Read a NUL-terminated wide string and free it with `LocalFree`.
    unsafe fn take_wide(p: *mut u16) -> String {
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
        LocalFree(p as _);
        s
    }

    /// The current account's SID as a string (`S-1-5-21-…`).
    pub(super) fn current_sid() -> io::Result<String> {
        unsafe {
            let mut token: HANDLE = null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut len = 0u32;
            GetTokenInformation(token, TokenUser, null_mut(), 0, &mut len);
            let mut buf = vec![0u8; len as usize];
            let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr() as _, len, &mut len);
            CloseHandle(token);
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            let user = &*(buf.as_ptr() as *const TOKEN_USER);
            let mut s: *mut u16 = null_mut();
            if ConvertSidToStringSidW(user.User.Sid, &mut s) == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(take_wide(s))
        }
    }

    /// Set the DACL of `path` from an SDDL string (`D:P(...)`).
    pub(super) fn set_dacl_sddl(path: &Path, sddl: &str) -> io::Result<()> {
        unsafe {
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(sddl.as_ref()).as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let (mut present, mut defaulted) = (0, 0);
            let mut dacl: *mut ACL = null_mut();
            if GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) == 0 {
                let e = io::Error::last_os_error();
                LocalFree(sd as _);
                return Err(e);
            }
            let name = wide(path.as_os_str());
            let rc = SetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                dacl,
                null(),
            );
            LocalFree(sd as _);
            if rc != ERROR_SUCCESS {
                return Err(io::Error::from_raw_os_error(rc as i32));
            }
            Ok(())
        }
    }

    /// The DACL of `path` as SDDL.
    fn dacl_sddl(path: &Path) -> io::Result<String> {
        unsafe {
            let name = wide(path.as_os_str());
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            let rc = GetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut sd,
            );
            if rc != ERROR_SUCCESS {
                return Err(io::Error::from_raw_os_error(rc as i32));
            }
            let mut s: *mut u16 = null_mut();
            let ok = ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut s,
                null_mut(),
            );
            LocalFree(sd as _);
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(take_wide(s))
        }
    }

    fn owner_only_sddl() -> io::Result<String> {
        Ok(format!(
            "D:P(A;;FA;;;{})(A;;FA;;;SY)(A;;FA;;;BA)",
            current_sid()?
        ))
    }

    pub(super) fn restrict_to_owner(path: &Path) -> io::Result<()> {
        set_dacl_sddl(path, &owner_only_sddl()?)
    }

    pub(super) fn create_private(path: &Path) -> io::Result<std::fs::File> {
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL,
        };
        unsafe {
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(owner_only_sddl()?.as_ref()).as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            };
            // CreateFileW(CREATE_NEW) with this security descriptor: the file never exists with another DACL.
            let name = wide(path.as_os_str());
            let h = CreateFileW(
                name.as_ptr(),
                GENERIC_WRITE,
                0,
                &sa,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            let err = io::Error::last_os_error();
            LocalFree(sd as _);
            if h == INVALID_HANDLE_VALUE {
                return Err(err);
            }
            Ok(std::fs::File::from_raw_handle(h as _))
        }
    }

    pub(super) fn other_readers(path: &Path) -> io::Result<Vec<String>> {
        Ok(readers_in_sddl(&dacl_sddl(path)?, &current_sid()?))
    }
}

#[cfg(not(windows))]
mod imp {
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    pub(super) fn restrict_to_owner(path: &Path) -> io::Result<()> {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
    }

    pub(super) fn create_private(path: &Path) -> io::Result<std::fs::File> {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
    }

    pub(super) fn other_readers(path: &Path) -> io::Result<Vec<String>> {
        let mode = std::fs::metadata(path)?.permissions().mode();
        let mut out = vec![];
        if mode & 0o040 != 0 {
            out.push("group".to_string());
        }
        if mode & 0o004 != 0 {
            out.push("other".to_string());
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sddl_readers() {
        let me = "S-1-5-21-1-2-3-1001";
        assert!(readers_in_sddl(
            "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;S-1-5-21-1-2-3-1001)",
            me
        )
        .is_empty());
        assert_eq!(
            readers_in_sddl("D:(A;;FR;;;WD)(A;OICI;0x1200a9;;;BU)(A;;0x100000;;;AU)", me),
            ["WD", "BU"]
        );
        assert_eq!(
            readers_in_sddl("D:(A;OICIIO;GA;;;CO)(A;ID;GR;;;S-1-5-21-9)", me),
            ["S-1-5-21-9"],
            "inherit-only ACEs don't apply"
        );
        assert!(
            readers_in_sddl("D:(D;;FA;;;WD)", me).is_empty(),
            "deny ACEs grant nothing"
        );
    }

    #[test]
    fn a_restricted_file_has_no_other_readers() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("forge-acl-test-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("secret.key");
        std::fs::write(&f, "x").unwrap();
        #[cfg(windows)]
        {
            imp::set_dacl_sddl(
                &f,
                &format!("D:P(A;;FA;;;{})(A;;FR;;;WD)", imp::current_sid().unwrap()),
            )
            .unwrap();
            assert_eq!(other_readers(&f).unwrap(), ["WD"]);
        }
        restrict_to_owner(&f).unwrap();
        assert!(other_readers(&f).unwrap().is_empty());
        assert_eq!(
            std::fs::read_to_string(&f).unwrap(),
            "x",
            "the owner can still read it"
        );
        // Created restricted: no other readers from the first moment, writable by the owner, never over an
        // existing file.
        let p = dir.join("private.key");
        {
            use std::io::Write as _;
            let mut file = create_private(&p).unwrap();
            assert!(other_readers(&p).unwrap().is_empty());
            file.write_all(b"secret").unwrap();
        }
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "secret");
        assert!(
            create_private(&p).is_err(),
            "an existing file is not reused"
        );
        let _ = std::fs::remove_dir_all(&dir); // our own unique folder
    }
}
