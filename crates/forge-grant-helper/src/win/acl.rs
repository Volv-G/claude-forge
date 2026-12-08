//! SIDs, security descriptors and DACL rebuilding.

use super::{from_pwstr, wide, Handle};
use crate::security::SecError;
use windows_sys::Win32::Foundation::{
    GetLastError, LocalFree, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND,
    ERROR_SHARING_VIOLATION, HANDLE,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSidToSidW, GetSecurityInfo, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    AddAccessAllowedAceEx, AddAce, EqualSid, GetAce, GetLengthSid, GetSecurityDescriptorControl,
    GetTokenInformation, InitializeAcl, TokenUser, ACE_HEADER, ACL, ACL_REVISION,
    DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

pub const ACCESS_ALLOWED: u8 = 0;
pub const ACCESS_DENIED: u8 = 1;
pub const OBJECT_INHERIT_ACE: u8 = 0x01;
pub const CONTAINER_INHERIT_ACE: u8 = 0x02;
pub const INHERITED_ACE: u8 = 0x10;
/// `FILE_GENERIC_READ | FILE_GENERIC_EXECUTE` (`RX`).
pub const READ_MASK: u32 = 0x0012_00A9;
/// Modify (`M`): read, write, execute, delete; no `WRITE_DAC`, no `WRITE_OWNER`.
pub const MODIFY_MASK: u32 = 0x0013_01BF;
pub const OWNER_RIGHTS_SID: &str = "S-1-3-4";

/// Map a Win32 error code to a [`SecError`].
pub fn map_err(code: u32, what: &str) -> SecError {
    match code {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => SecError::NotFound(what.to_string()),
        ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | 1314 => {
            SecError::AccessDenied(what.to_string())
        }
        c => SecError::Other(format!("{what}: Win32 error {c}")),
    }
}

pub fn last_err(what: &str) -> SecError {
    map_err(unsafe { GetLastError() }, what)
}

/// A SID as owned bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct Sid(pub Vec<u8>);

impl Sid {
    pub fn ptr(&self) -> PSID {
        self.0.as_ptr() as PSID
    }

    pub fn parse(s: &str) -> Result<Sid, SecError> {
        let w = wide(s);
        let mut p: PSID = std::ptr::null_mut();
        if unsafe { ConvertStringSidToSidW(w.as_ptr(), &mut p) } == 0 {
            return Err(last_err(&format!("SID {s}")));
        }
        let n = unsafe { GetLengthSid(p) } as usize;
        let v = unsafe { std::slice::from_raw_parts(p as *const u8, n) }.to_vec();
        unsafe { LocalFree(p as _) };
        Ok(Sid(v))
    }

    pub fn string(&self) -> String {
        sid_string(self.ptr())
    }
}

pub fn sid_string(p: PSID) -> String {
    let mut out: *mut u16 = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(p, &mut out) } == 0 {
        return String::new();
    }
    let s = unsafe { from_pwstr(out) };
    unsafe { LocalFree(out as _) };
    s
}

pub fn sid_eq(a: PSID, b: PSID) -> bool {
    unsafe { EqualSid(a, b) != 0 }
}

/// The SID of the user the process runs as.
pub fn current_user() -> Result<Sid, SecError> {
    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(last_err("OpenProcessToken"));
    }
    let token = Handle(token);
    let mut len = 0u32;
    unsafe { GetTokenInformation(token.0, TokenUser, std::ptr::null_mut(), 0, &mut len) };
    let mut buf = vec![0u8; len as usize];
    if unsafe { GetTokenInformation(token.0, TokenUser, buf.as_mut_ptr() as _, len, &mut len) } == 0
    {
        return Err(last_err("GetTokenInformation"));
    }
    let tu = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    let n = unsafe { GetLengthSid(tu.User.Sid) } as usize;
    Ok(Sid(unsafe {
        std::slice::from_raw_parts(tu.User.Sid as *const u8, n)
    }
    .to_vec()))
}

/// A security descriptor read from a handle, freed on drop.
pub struct SecDesc {
    sd: PSECURITY_DESCRIPTOR,
    pub owner: PSID,
    pub dacl: *mut ACL,
    pub protected: bool,
}

impl Drop for SecDesc {
    fn drop(&mut self) {
        if !self.sd.is_null() {
            unsafe { LocalFree(self.sd as _) };
        }
    }
}

/// Read owner and DACL through an open handle (`READ_CONTROL`).
pub fn read(h: HANDLE, what: &str) -> Result<SecDesc, SecError> {
    let mut owner: PSID = std::ptr::null_mut();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let rc = unsafe {
        GetSecurityInfo(
            h,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut sd,
        )
    };
    if rc != 0 {
        return Err(map_err(rc, what));
    }
    let mut control = 0u16;
    let mut rev = 0u32;
    let protected = unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut rev) } != 0
        && control & SE_DACL_PROTECTED != 0;
    Ok(SecDesc {
        sd,
        owner,
        dacl,
        protected,
    })
}

/// One ACE of an existing DACL.
#[derive(Clone, Copy)]
pub struct AceRef {
    pub ptr: *const u8,
    pub kind: u8,
    pub flags: u8,
    pub size: u16,
    /// For allow and deny ACEs.
    pub mask: u32,
    pub sid: PSID,
}

/// The ACEs of a DACL (a NULL DACL has none).
pub fn aces(dacl: *const ACL) -> Vec<AceRef> {
    let mut out = vec![];
    if dacl.is_null() {
        return out;
    }
    let count = unsafe { (*dacl).AceCount } as u32;
    for i in 0..count {
        let mut p: *mut std::ffi::c_void = std::ptr::null_mut();
        if unsafe { GetAce(dacl, i, &mut p) } == 0 || p.is_null() {
            continue;
        }
        let h = unsafe { &*(p as *const ACE_HEADER) };
        let (mask, sid) = if h.AceType == ACCESS_ALLOWED || h.AceType == ACCESS_DENIED {
            // ACCESS_ALLOWED_ACE / ACCESS_DENIED_ACE: header (4), mask (4), then the SID.
            let mask = unsafe { *((p as *const u8).add(4) as *const u32) };
            (mask, unsafe { (p as *const u8).add(8) } as PSID)
        } else {
            (0, std::ptr::null_mut())
        };
        out.push(AceRef {
            ptr: p as *const u8,
            kind: h.AceType,
            flags: h.AceFlags,
            size: h.AceSize,
            mask,
            sid,
        });
    }
    out
}

/// What goes into a rebuilt DACL.
enum Item<'a> {
    Kept(AceRef),
    New { mask: u32, flags: u8, sid: &'a Sid },
}

/// Rebuild a DACL: keep every ACE except the allow ACEs of `remove_sid` (explicit or inherited) and the allow ACEs of
/// `owner_rights` with exactly `owner_rights_mask` (the one this helper adds), then add `add` as explicit ACEs
/// right before the first inherited one (canonical order). Returns the ACL as `u32`-aligned bytes.
pub fn rebuild(
    old: *const ACL,
    remove_sid: &Sid,
    owner_rights: &Sid,
    owner_rights_mask: u32,
    add: &[(u32, u8, &Sid)],
) -> Result<Vec<u32>, SecError> {
    let existing = aces(old);
    let mut items: Vec<Item> = vec![];
    let mut insert_at = None;
    for a in existing {
        if a.kind == ACCESS_ALLOWED
            && (sid_eq(a.sid, remove_sid.ptr())
                || (sid_eq(a.sid, owner_rights.ptr()) && a.mask == owner_rights_mask))
        {
            continue;
        }
        if insert_at.is_none() && a.flags & INHERITED_ACE != 0 {
            insert_at = Some(items.len());
        }
        items.push(Item::Kept(a));
    }
    let at = insert_at.unwrap_or(items.len());
    for (i, (mask, flags, sid)) in add.iter().enumerate() {
        items.insert(
            at + i,
            Item::New {
                mask: *mask,
                flags: *flags,
                sid,
            },
        );
    }
    // 8 bytes of ACL header, then each ACE; a new allow ACE is 8 bytes plus the SID.
    let mut size = 8usize;
    for it in &items {
        size += match it {
            Item::Kept(a) => a.size as usize,
            Item::New { sid, .. } => 8 + sid.0.len(),
        };
    }
    let size = (size + 3) & !3;
    let mut buf = vec![0u32; size / 4];
    let acl = buf.as_mut_ptr() as *mut ACL;
    let revision = if old.is_null() {
        ACL_REVISION
    } else {
        (unsafe { (*old).AclRevision } as u32).max(ACL_REVISION)
    };
    if unsafe { InitializeAcl(acl, size as u32, revision) } == 0 {
        return Err(last_err("InitializeAcl"));
    }
    for it in &items {
        let ok = match it {
            Item::Kept(a) => unsafe {
                AddAce(acl, revision, u32::MAX, a.ptr as *const _, a.size as u32)
            },
            Item::New { mask, flags, sid } => unsafe {
                AddAccessAllowedAceEx(acl, revision, *flags as u32, *mask, sid.ptr())
            },
        };
        if ok == 0 {
            return Err(last_err("building the ACL"));
        }
    }
    Ok(buf)
}

/// An empty DACL, `u32`-aligned.
pub fn empty_acl() -> Vec<u32> {
    let mut buf = vec![0u32; 2];
    unsafe { InitializeAcl(buf.as_mut_ptr() as *mut ACL, 8, ACL_REVISION) };
    buf
}
