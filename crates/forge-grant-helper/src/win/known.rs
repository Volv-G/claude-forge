//! The reference folders of the path policy (6.2): known folders through `SHGetKnownFolderPath` (so Documents, Desktop
//! and Pictures redirected into OneDrive are followed), OneDrive roots from the registry and the environment, and
//! the system folders.

use super::{from_pwstr, registry};
use crate::security::{RefBase, SecError, SecResult};
use forge_grants::policy::UserFolders;
use forge_grants::WinPath;
use windows_sys::core::GUID;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_LocalAppData,
    FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Profile, FOLDERID_ProgramData,
    FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86, FOLDERID_RoamingAppData, FOLDERID_Videos,
    FOLDERID_Windows, SHGetKnownFolderPath,
};

fn known(id: &GUID) -> Option<WinPath> {
    let mut p: *mut u16 = std::ptr::null_mut();
    let hr = unsafe { SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut p) };
    if hr != 0 || p.is_null() {
        return None;
    }
    let s = unsafe { from_pwstr(p) };
    unsafe { CoTaskMemFree(p as _) };
    WinPath::parse(&s).ok()
}

fn env_path(name: &str) -> Option<WinPath> {
    std::env::var(name)
        .ok()
        .and_then(|v| WinPath::parse(&v).ok())
}

/// OneDrive roots: every `HKCU\Software\Microsoft\OneDrive\Accounts\*\UserFolder`, plus `%OneDrive%` and friends.
fn onedrive_roots() -> Vec<WinPath> {
    let base = "Software\\Microsoft\\OneDrive\\Accounts";
    let mut out: Vec<WinPath> = vec![];
    for k in registry::sub_keys(base) {
        if let Some(v) = registry::get_string(&format!("{base}\\{k}"), "UserFolder") {
            if let Ok(p) = WinPath::parse(&v) {
                out.push(p);
            }
        }
    }
    for var in ["OneDrive", "OneDriveCommercial", "OneDriveConsumer"] {
        if let Some(p) = env_path(var) {
            out.push(p);
        }
    }
    let mut unique: Vec<WinPath> = vec![];
    for p in out {
        if !unique.iter().any(|q| q.same(&p)) {
            unique.push(p);
        }
    }
    unique
}

pub fn reference_base() -> SecResult<RefBase> {
    let profile = known(&FOLDERID_Profile)
        .ok_or_else(|| SecError::Other("can't read the user's profile folder".into()))?;
    let profiles_dir = profile
        .parent()
        .ok_or_else(|| SecError::Other("the profile folder has no parent".into()))?;
    let user = UserFolders {
        documents: known(&FOLDERID_Documents),
        desktop: known(&FOLDERID_Desktop),
        downloads: known(&FOLDERID_Downloads),
        pictures: known(&FOLDERID_Pictures),
        videos: known(&FOLDERID_Videos),
        music: known(&FOLDERID_Music),
        onedrive_roots: onedrive_roots(),
        appdata_local: known(&FOLDERID_LocalAppData),
        appdata_roaming: known(&FOLDERID_RoamingAppData),
        profile,
    };
    let mut system_dirs: Vec<WinPath> = [
        known(&FOLDERID_Windows),
        known(&FOLDERID_ProgramFiles),
        known(&FOLDERID_ProgramFilesX86),
        known(&FOLDERID_ProgramData),
        env_path("WINDIR"),
        env_path("ProgramFiles"),
        env_path("ProgramFiles(x86)"),
        env_path("ProgramData"),
    ]
    .into_iter()
    .flatten()
    .collect();
    let mut seen: Vec<WinPath> = vec![];
    system_dirs.retain(|p| {
        let dup = seen.iter().any(|q| q.same(p));
        if !dup {
            seen.push(p.clone());
        }
        !dup
    });
    Ok(RefBase {
        profiles_dirs: vec![profiles_dir],
        user,
        system_dirs,
    })
}
