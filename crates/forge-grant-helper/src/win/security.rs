//! The real [`Security`] backend: Win32 file and ACL calls.
//!
//! Safety properties (design 6.2, 7.5):
//!
//! - the target is opened once, canonicalised from that handle, and its ACL is later set through a handle whose file
//!   identity (volume serial + file index) is compared with the one recorded when the target was checked;
//! - children are opened with `FILE_FLAG_OPEN_REPARSE_POINT` and the reparse attribute is read from the *handle*, so a
//!   junction swapped in after the listing is skipped, never followed;
//! - ACE changes are made by rebuilding the DACL (keep every other ACE, add ours before the inherited ones) and
//!   `SetSecurityInfo` on the handle: no system propagation is relied on (spike S1: own walker).

use super::acl::*;
use super::{from_wide, known, long, wide, Handle};
use crate::security::*;
use windows_sys::Win32::Foundation::{ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Authorization::{
    BuildTrusteeWithSidW, GetEffectiveRightsFromAclW, SetNamedSecurityInfoW, SetSecurityInfo,
    SE_FILE_OBJECT, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    UNPROTECTED_DACL_SECURITY_INFORMATION,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, DeleteFileW, FileDispositionInfo, FindClose, FindFirstFileW, FindNextFileW,
    GetDriveTypeW, GetFileInformationByHandle, GetFinalPathNameByHandleW,
    GetVolumeInformationByHandleW, MoveFileExW, RemoveDirectoryW, SetFileInformationByHandle,
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING, READ_CONTROL, VOLUME_NAME_DOS, WIN32_FIND_DATAW, WRITE_DAC,
    WRITE_OWNER,
};

const DRIVE_FIXED: u32 = 3;
const FILE_PERSISTENT_ACLS: u32 = 0x0000_0008;
const FILE_LIST_DIRECTORY: u32 = 0x0001;

pub struct WinSecurity {
    user: Sid,
    grantee: Sid,
    owner_rights: Sid,
}

impl WinSecurity {
    pub fn new(grantee_sid: &str) -> SecResult<WinSecurity> {
        Ok(WinSecurity {
            user: current_user()?,
            grantee: Sid::parse(grantee_sid)?,
            owner_rights: Sid::parse(OWNER_RIGHTS_SID)?,
        })
    }

    fn open(&self, path: &str, access: u32, extra: u32) -> SecResult<Handle> {
        let w = wide(&long(path));
        let h = unsafe {
            CreateFileW(
                w.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | extra,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(last_err(path));
        }
        Ok(Handle(h))
    }
}

fn info(h: &Handle, path: &str) -> SecResult<BY_HANDLE_FILE_INFORMATION> {
    let mut i: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(h.0, &mut i) } == 0 {
        return Err(last_err(path));
    }
    Ok(i)
}

fn identity(i: &BY_HANDLE_FILE_INFORMATION) -> String {
    format!(
        "{:08x}:{:08x}{:08x}",
        i.dwVolumeSerialNumber, i.nFileIndexHigh, i.nFileIndexLow
    )
}

fn kind_of(attrs: u32) -> Kind {
    if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        Kind::Reparse
    } else if attrs & FILE_ATTRIBUTE_DIRECTORY != 0 {
        Kind::Dir
    } else {
        Kind::File
    }
}

fn strip_verbatim(p: &str) -> String {
    p.strip_prefix("\\\\?\\").unwrap_or(p).to_string()
}

impl Security for WinSecurity {
    fn user_sid(&self) -> String {
        self.user.string()
    }

    fn resolve(&self, requested: &str) -> SecResult<Resolved> {
        // READ_CONTROL | WRITE_DAC: the user must be able to change this ACL; follows junctions and symlinks.
        let h = self.open(requested, READ_CONTROL | WRITE_DAC, 0)?;
        let mut buf = vec![0u16; 2048];
        let n = unsafe {
            GetFinalPathNameByHandleW(
                h.0,
                buf.as_mut_ptr(),
                buf.len() as u32,
                FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
            )
        } as usize;
        if n == 0 || n >= buf.len() {
            return Err(SecError::Other(format!(
                "can't read the final path of {requested}"
            )));
        }
        let final_path = String::from_utf16_lossy(&buf[..n]);
        if final_path.starts_with("\\\\?\\UNC\\") || !final_path.starts_with("\\\\?\\") {
            return Err(SecError::Refused(
                "network folders can't be granted".to_string(),
            ));
        }
        let canonical = strip_verbatim(&final_path);
        // Local, fixed, persistent ACLs (NTFS or ReFS).
        let mut flags = 0u32;
        let mut fs = [0u16; 64];
        let ok = unsafe {
            GetVolumeInformationByHandleW(
                h.0,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut flags,
                fs.as_mut_ptr(),
                fs.len() as u32,
            )
        };
        if ok == 0 {
            return Err(last_err("reading the volume"));
        }
        let fsname = from_wide(&fs);
        if flags & FILE_PERSISTENT_ACLS == 0 || !(fsname == "NTFS" || fsname == "ReFS") {
            return Err(SecError::Refused(format!(
                "the volume is {fsname}: only NTFS and ReFS folders (with permissions) can be granted"
            )));
        }
        let root = wide(&format!("{}\\", &canonical[..2]));
        if unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED {
            return Err(SecError::Refused(
                "only fixed local drives can be granted".to_string(),
            ));
        }
        let i = info(&h, requested)?;
        Ok(Resolved {
            canonical,
            is_dir: i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0,
            id: identity(&i),
        })
    }

    fn reference_base(&self) -> SecResult<RefBase> {
        known::reference_base()
    }

    fn inspect(&self, path: &str) -> SecResult<Info> {
        let h = self.open(path, FILE_READ_ATTRIBUTES, FILE_FLAG_OPEN_REPARSE_POINT)?;
        let i = info(&h, path)?;
        let kind = kind_of(i.dwFileAttributes);
        drop(h);
        // The DACL and owner need READ_CONTROL, which an object that excludes the user doesn't give. Then the owner
        // can't be read: such an object inside a folder the user granted is taken to be Forge's (the grantee's):
        // nobody else locks the user out there. The cleanup still asks before it deletes anything.
        let h = match self.open(path, READ_CONTROL, FILE_FLAG_OPEN_REPARSE_POINT) {
            Ok(h) => h,
            Err(SecError::AccessDenied(_)) => {
                return Ok(Info {
                    kind,
                    owner: self.grantee.string(),
                    dacl_protected: true,
                    hard_links: i.nNumberOfLinks,
                    user_access: false,
                    grantee_ace: false,
                })
            }
            Err(e) => return Err(e),
        };
        let sd = read(h.0, path)?;
        let list = aces(sd.dacl);
        let grantee_ace = list
            .iter()
            .any(|a| a.kind == ACCESS_ALLOWED && sid_eq(a.sid, self.grantee.ptr()));
        let user_access = if sd.dacl.is_null() {
            true
        } else {
            let mut trustee: TRUSTEE_W = unsafe { std::mem::zeroed() };
            unsafe { BuildTrusteeWithSidW(&mut trustee, self.user.ptr()) };
            let mut mask = 0u32;
            let rc = unsafe { GetEffectiveRightsFromAclW(sd.dacl, &trustee, &mut mask) };
            rc != 0 || mask & FILE_LIST_DIRECTORY != 0
        };
        Ok(Info {
            kind,
            owner: sid_string(sd.owner),
            dacl_protected: sd.protected,
            hard_links: i.nNumberOfLinks,
            user_access,
            grantee_ace,
        })
    }

    fn list_children(&self, dir: &str) -> SecResult<Vec<Child>> {
        // Never list through a reparse point: the attribute is read from the handle we opened without following.
        let h = self.open(dir, FILE_READ_ATTRIBUTES, FILE_FLAG_OPEN_REPARSE_POINT)?;
        let i = info(&h, dir)?;
        drop(h);
        match kind_of(i.dwFileAttributes) {
            Kind::Reparse => return Err(SecError::Other(format!("{dir} is a reparse point"))),
            Kind::File => return Err(SecError::Other(format!("{dir} is not a folder"))),
            Kind::Dir => {}
        }
        let pattern = wide(&format!("{}\\*", long(dir).trim_end_matches('\\')));
        let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
        let find = unsafe { FindFirstFileW(pattern.as_ptr(), &mut data) };
        if find == INVALID_HANDLE_VALUE {
            return Err(last_err(dir));
        }
        let mut out = vec![];
        loop {
            let name = from_wide(&data.cFileName);
            if name != "." && name != ".." {
                out.push(Child {
                    path: format!("{}\\{name}", dir.trim_end_matches('\\')),
                    kind: kind_of(data.dwFileAttributes),
                });
            }
            if unsafe { FindNextFileW(find, &mut data) } == 0 {
                let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
                unsafe { FindClose(find) };
                if code != ERROR_NO_MORE_FILES {
                    return Err(map_err(code, dir));
                }
                break;
            }
        }
        Ok(out)
    }

    fn explicit_grantee_ace(&self, path: &str, sid: &str) -> SecResult<bool> {
        let want = Sid::parse(sid)?;
        let h = self.open(path, READ_CONTROL, 0)?;
        let sd = read(h.0, path)?;
        Ok(aces(sd.dacl).iter().any(|a| {
            (a.kind == ACCESS_ALLOWED || a.kind == ACCESS_DENIED)
                && a.flags & INHERITED_ACE == 0
                && sid_eq(a.sid, want.ptr())
        }))
    }

    fn set_grantee(
        &self,
        path: &str,
        sid: &str,
        desired: Option<Desired>,
        target: Target<'_>,
    ) -> SecResult<SetOutcome> {
        let who = if sid == self.grantee.string() {
            self.grantee.clone()
        } else {
            Sid::parse(sid)?
        };
        let (h, is_root) = match target {
            Target::Root { .. } => (self.open(path, READ_CONTROL | WRITE_DAC, 0)?, true),
            Target::Child => (
                self.open(path, READ_CONTROL | WRITE_DAC, FILE_FLAG_OPEN_REPARSE_POINT)?,
                false,
            ),
        };
        let i = info(&h, path)?;
        if let Target::Root { id } = target {
            if identity(&i) != id {
                return Err(SecError::Other(format!(
                    "{path} is not the object that was checked"
                )));
            }
        }
        if !is_root && i.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Ok(SetOutcome::SkippedReparse);
        }
        let sd = read(h.0, path)?;
        if desired.is_some() && !is_root && sd.protected {
            return Ok(SetOutcome::SkippedProtected);
        }
        let is_dir = i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        let flags = if is_dir {
            OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
        } else {
            0
        };
        let mut add: Vec<(u32, u8, &Sid)> = vec![];
        if let Some(d) = desired {
            if d.write {
                add.push((MODIFY_MASK, flags, &who));
                add.push((MODIFY_MASK, flags, &self.owner_rights));
            } else {
                add.push((READ_MASK, flags, &who));
            }
        }
        let acl = rebuild(sd.dacl, &who, &self.owner_rights, MODIFY_MASK, &add)?;
        let prot = if sd.protected {
            PROTECTED_DACL_SECURITY_INFORMATION
        } else {
            UNPROTECTED_DACL_SECURITY_INFORMATION
        };
        let rc = unsafe {
            SetSecurityInfo(
                h.0,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | prot,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                acl.as_ptr() as *const _,
                std::ptr::null(),
            )
        };
        if rc != 0 {
            return Err(map_err(rc, path));
        }
        Ok(SetOutcome::Done)
    }

    fn take_over(&self, path: &str, user_sid: &str) -> SecResult<()> {
        let user = Sid::parse(user_sid)?;
        let h = self.open(
            path,
            READ_CONTROL | WRITE_OWNER | WRITE_DAC,
            FILE_FLAG_OPEN_REPARSE_POINT,
        )?;
        let i = info(&h, path)?;
        if i.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(SecError::Other(format!("{path} is a reparse point")));
        }
        let rc = unsafe {
            SetSecurityInfo(
                h.0,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                user.ptr(),
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        if rc != 0 {
            return Err(map_err(rc, path));
        }
        drop(h);
        // Back to inherited-only: the named variant recomputes the inherited ACEs from the parent.
        let acl = empty_acl();
        let w = wide(&long(path));
        let rc = unsafe {
            SetNamedSecurityInfoW(
                w.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | UNPROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                acl.as_ptr() as *const _,
                std::ptr::null(),
            )
        };
        if rc != 0 {
            return Err(map_err(rc, path));
        }
        Ok(())
    }

    fn delete_reparse(&self, path: &str) -> SecResult<()> {
        let h = self.open(
            path,
            DELETE | FILE_READ_ATTRIBUTES,
            FILE_FLAG_OPEN_REPARSE_POINT,
        )?;
        let i = info(&h, path)?;
        if i.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
            return Err(SecError::Other(format!("{path} is not a reparse point")));
        }
        let d = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        let ok = unsafe {
            SetFileInformationByHandle(
                h.0,
                FileDispositionInfo,
                &d as *const _ as *const _,
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(last_err(path));
        }
        Ok(())
    }

    fn delete_entry(&self, path: &str) -> SecResult<()> {
        let h = self.open(path, FILE_READ_ATTRIBUTES, FILE_FLAG_OPEN_REPARSE_POINT)?;
        let i = info(&h, path)?;
        drop(h);
        let w = wide(&long(path));
        let ok = if i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            unsafe { RemoveDirectoryW(w.as_ptr()) }
        } else {
            unsafe { DeleteFileW(w.as_ptr()) }
        };
        if ok == 0 {
            return Err(last_err(path));
        }
        Ok(())
    }

    fn rename(&self, path: &str, new_name: &str) -> SecResult<String> {
        if new_name.contains(['\\', '/', ':']) || new_name.is_empty() {
            return Err(SecError::Other("bad folder name".into()));
        }
        let parent = path
            .trim_end_matches('\\')
            .rsplit_once('\\')
            .map(|(p, _)| p.to_string())
            .ok_or_else(|| SecError::Other("no parent folder".into()))?;
        let new_path = format!("{parent}\\{new_name}");
        let (a, b) = (wide(&long(path)), wide(&long(&new_path)));
        if unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), 0) } == 0 {
            return Err(last_err(path));
        }
        Ok(new_path)
    }
}
