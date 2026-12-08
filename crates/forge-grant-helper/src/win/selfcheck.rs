//! The self-check's ACL reader and the `Run` entry (7.6).

use super::acl::*;
use super::{registry, wide};
use crate::selfcheck::{AclEntry, AclInfo, SelfCheckSource};
use std::path::Path;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
};

pub struct WinSelfCheck;

impl SelfCheckSource for WinSelfCheck {
    fn acl(&self, path: &Path) -> Result<AclInfo, String> {
        let w = wide(&path.to_string_lossy());
        let mut owner: PSID = std::ptr::null_mut();
        let mut dacl: *mut windows_sys::Win32::Security::ACL = std::ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let rc = unsafe {
            GetNamedSecurityInfoW(
                w.as_ptr(),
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
            return Err(map_err(rc, &path.to_string_lossy()).to_string());
        }
        let info = AclInfo {
            owner: sid_string(owner),
            aces: if dacl.is_null() {
                // A NULL DACL gives everyone everything.
                vec![AclEntry {
                    sid: "S-1-1-0".into(),
                    allow: true,
                    mask: 0x1000_0000,
                }]
            } else {
                aces(dacl)
                    .into_iter()
                    .filter(|a| a.kind == ACCESS_ALLOWED || a.kind == ACCESS_DENIED)
                    .map(|a| AclEntry {
                        sid: sid_string(a.sid),
                        allow: a.kind == ACCESS_ALLOWED,
                        mask: a.mask,
                    })
                    .collect()
            },
        };
        unsafe { LocalFree(sd as _) };
        Ok(info)
    }

    fn run_entry(&self) -> Option<String> {
        registry::get_string(registry::RUN_KEY, registry::RUN_VALUE)
    }
}
