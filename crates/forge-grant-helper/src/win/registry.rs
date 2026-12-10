//! A minimal HKCU reader/writer (the OneDrive roots, the `Run` entry).

use super::{from_wide, wide};
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ,
};

pub const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
pub const RUN_VALUE: &str = "ClaudeForgeGrantHelper";

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

fn open(sub: &str, access: u32) -> Option<Key> {
    let mut h: HKEY = std::ptr::null_mut();
    let w = wide(sub);
    (unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, w.as_ptr(), 0, access, &mut h) } == ERROR_SUCCESS)
        .then_some(Key(h))
}

/// Is the user's hive `HKEY_USERS\<sid>` loaded (the profile is loaded in this session)?
pub fn user_hive_loaded(sid: &str) -> bool {
    use windows_sys::Win32::System::Registry::HKEY_USERS;
    let mut h: HKEY = std::ptr::null_mut();
    let w = wide(sid);
    let ok = unsafe { RegOpenKeyExW(HKEY_USERS, w.as_ptr(), 0, KEY_READ, &mut h) } == ERROR_SUCCESS;
    if ok {
        unsafe { RegCloseKey(h) };
    }
    ok
}

/// A string value of `HKCU\<sub>`.
pub fn get_string(sub: &str, name: &str) -> Option<String> {
    let key = open(sub, KEY_READ)?;
    let n = wide(name);
    let mut len = 0u32;
    let rc = unsafe {
        RegQueryValueExW(
            key.0,
            n.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut len,
        )
    };
    if rc != ERROR_SUCCESS || len == 0 {
        return None;
    }
    let mut buf = vec![0u16; (len as usize).div_ceil(2) + 1];
    let rc = unsafe {
        RegQueryValueExW(
            key.0,
            n.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut u8,
            &mut len,
        )
    };
    (rc == ERROR_SUCCESS).then(|| from_wide(&buf))
}

/// The names of the sub-keys of `HKCU\<sub>`.
pub fn sub_keys(sub: &str) -> Vec<String> {
    let Some(key) = open(sub, KEY_READ) else {
        return vec![];
    };
    let mut out = vec![];
    for i in 0.. {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        let rc = unsafe {
            RegEnumKeyExW(
                key.0,
                i,
                buf.as_mut_ptr(),
                &mut len,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if rc != ERROR_SUCCESS {
            break;
        }
        out.push(String::from_utf16_lossy(&buf[..len as usize]));
    }
    out
}

pub fn set_string(sub: &str, name: &str, value: &str) -> bool {
    let Some(key) = open(sub, KEY_SET_VALUE) else {
        return false;
    };
    let (n, v) = (wide(name), wide(value));
    unsafe {
        RegSetValueExW(
            key.0,
            n.as_ptr(),
            0,
            REG_SZ,
            v.as_ptr() as *const u8,
            (v.len() * 2) as u32,
        ) == ERROR_SUCCESS
    }
}

pub fn delete_value(sub: &str, name: &str) -> bool {
    let Some(key) = open(sub, KEY_SET_VALUE) else {
        return false;
    };
    let n = wide(name);
    unsafe { RegDeleteValueW(key.0, n.as_ptr()) == ERROR_SUCCESS }
}
