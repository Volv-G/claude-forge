//! Self-install and uninstall (docs/access-grants.md): `forge-grant-helper.exe install` does what the clone-and-build
//! installer does after the build (it runs this same code from the freshly built binary), so a downloaded release
//! and a binary built from a clone end up in the same state: the binary in `%LOCALAPPDATA%\Programs\
//! ClaudeForgeGrantHelper`, the config with the service account's SID and the never-grantable Forge folders, the
//! pairing key (DPAPI), and the `HKCU\...\Run` entry. Everything that touches Windows is behind [`InstallPlatform`]
//! and [`RunEntry`] so the logic is tested with a temporary `LOCALAPPDATA` and fakes.

use crate::config::{Config, KeyProtector, Paths};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const EXE_NAME: &str = "forge-grant-helper.exe";
pub const DEFAULT_FORGE_URL: &str = "http://127.0.0.1:7300";
pub const DEFAULT_SERVICE_ACCOUNT: &str = "forge";

/// The text printed by `--version`.
pub fn version_text() -> String {
    format!("forge-grant-helper {}", env!("CARGO_PKG_VERSION"))
}

/// The options of `install` (`--dir` is handled by the caller).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstallArgs {
    pub forge_url: Option<String>,
    pub service_account: Option<String>,
    pub forge_data_dir: Option<String>,
    pub forge_app_dir: Option<String>,
    pub forge_profile: Option<String>,
    /// Read the pairing key from stdin instead of prompting.
    pub pairing_key_stdin: bool,
    /// The commit a clone build came from (the clone installer passes it; a release install has none).
    pub commit: Option<String>,
}

/// Parse the options after `install`. Unknown options are an error (a typo must not silently install with defaults).
pub fn parse_install_args(rest: &[String]) -> Result<InstallArgs, String> {
    let mut out = InstallArgs::default();
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        let (name, inline) = match a.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v.to_string())),
            _ => (a.as_str(), None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            let v = match inline.clone() {
                Some(v) => Some(v),
                None => it.next().cloned(),
            };
            match v {
                Some(v) if !v.is_empty() => Ok(v),
                _ => Err(format!("{name} needs a value")),
            }
        };
        match name {
            "--forge-url" => out.forge_url = Some(value(name)?),
            "--service-account" => out.service_account = Some(value(name)?),
            "--forge-data-dir" => out.forge_data_dir = Some(value(name)?),
            "--forge-app-dir" => out.forge_app_dir = Some(value(name)?),
            "--forge-profile" => out.forge_profile = Some(value(name)?),
            "--commit" => {
                let c = value(name)?;
                if c.len() != 40 || !c.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err("--commit must be a 40-digit commit hash".into());
                }
                out.commit = Some(c.to_ascii_lowercase());
            }
            "--pairing-key-stdin" if inline.is_none() => out.pairing_key_stdin = true,
            other => return Err(format!("unknown option `{other}` for install")),
        }
    }
    Ok(out)
}

/// What the install needs to know about this machine and this process.
pub trait InstallPlatform {
    /// Is the process elevated (an administrator's full token)? Unknown counts as yes.
    fn is_elevated(&self) -> bool;
    /// The signed-in user's account name without the domain.
    fn user_name(&self) -> String;
    fn user_sid(&self) -> String;
    fn computer_name(&self) -> String;
    /// The SID of an account (`NAME` on this machine or `DOMAIN\NAME`).
    fn account_sid(&self, account: &str) -> Result<String, String>;
}

/// The `HKCU\...\Run` entry of the helper.
pub trait RunEntry {
    fn get(&self) -> Option<String>;
    fn set(&self, command: &str) -> bool;
    fn delete(&self) -> bool;
}

/// An in-memory Run entry for tests.
#[derive(Default)]
pub struct FakeRunEntry(pub Mutex<Option<String>>);

impl RunEntry for FakeRunEntry {
    fn get(&self) -> Option<String> {
        self.0.lock().unwrap().clone()
    }
    fn set(&self, command: &str) -> bool {
        *self.0.lock().unwrap() = Some(command.to_string());
        true
    }
    fn delete(&self) -> bool {
        self.0.lock().unwrap().take().is_some()
    }
}

/// The folders of an installation, from `%LOCALAPPDATA%`, `%ProgramData%` and the profile.
#[derive(Debug, Clone)]
pub struct Layout {
    pub local_app_data: PathBuf,
    pub program_data: PathBuf,
    pub user_profile: PathBuf,
}

impl Layout {
    /// The folder of the installed binary.
    pub fn program_dir(&self) -> PathBuf {
        self.local_app_data
            .join("Programs")
            .join("ClaudeForgeGrantHelper")
    }
    pub fn exe(&self) -> PathBuf {
        self.program_dir().join(EXE_NAME)
    }
    /// The helper's own folder (config, store, audit).
    pub fn helper_dir(&self) -> PathBuf {
        self.local_app_data.join("ClaudeForge").join("GrantHelper")
    }
    pub fn default_data_dir(&self) -> PathBuf {
        self.program_data.join("ClaudeForge").join("data")
    }
    pub fn default_app_dir(&self) -> PathBuf {
        self.program_data.join("ClaudeForge").join("app")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallOutcome {
    pub exe: PathBuf,
    pub config: PathBuf,
    pub grantee_sid: String,
    pub copied: bool,
    pub paired: bool,
    /// Things that did not stop the install (a pairing key that was not accepted).
    pub warnings: Vec<String>,
}

/// The key as the UI shows it has a space after every 8 digits; drop all whitespace before parsing.
fn squeeze(s: &str) -> String {
    s.split_whitespace().collect()
}

fn account_name_part(account: &str) -> &str {
    account.rsplit('\\').next().unwrap_or(account)
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        std::fs::canonicalize(p)
            .unwrap_or_else(|_| p.to_path_buf())
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    };
    norm(a) == norm(b)
}

/// The command line the Run entry holds: the installed binary, and the helper folder only when it is not the default.
pub fn run_command(exe: &Path, helper_dir: &Path, layout: &Layout) -> String {
    let mut c = format!("\"{}\" run", exe.display());
    if !same_path(helper_dir, &layout.helper_dir()) {
        c.push_str(&format!(" --dir \"{}\"", helper_dir.display()));
    }
    c
}

/// The refusals that apply before anything is changed: elevated, or the service account itself.
pub fn check_who(plat: &dyn InstallPlatform, service_account: &str) -> Result<String, String> {
    if plat.is_elevated() {
        return Err(crate::keyerr::ELEVATED_MESSAGE.into());
    }
    let full = if service_account.contains('\\') {
        service_account.to_string()
    } else {
        format!("{}\\{service_account}", plat.computer_name())
    };
    let sid = plat
        .account_sid(&full)
        .map_err(|e| format!("can't find the service account `{service_account}`: {e}"))?;
    if plat
        .user_name()
        .eq_ignore_ascii_case(account_name_part(service_account))
        || plat.user_sid() == sid
    {
        return Err(format!(
            "run this as the user who approves requests, not as the service account `{service_account}`"
        ));
    }
    Ok(sid)
}

/// Install: refuse when elevated or running as the service account, copy `src_exe` to the program folder, write
/// the config, store the pairing key (`stdin_key`, or what `prompt` returns when the config is not paired yet) and
/// register the Run entry. Self-check and start are the caller's (they are Windows-only). All inputs are checked
/// before the first change.
#[allow(clippy::too_many_arguments)]
pub fn install(
    args: &InstallArgs,
    layout: &Layout,
    helper_dir: &Path,
    plat: &dyn InstallPlatform,
    reg: &dyn RunEntry,
    protector: &dyn KeyProtector,
    src_exe: &Path,
    stdin_key: Option<&str>,
    prompt: &mut dyn FnMut() -> Option<String>,
) -> Result<InstallOutcome, String> {
    let account = args
        .service_account
        .as_deref()
        .unwrap_or(DEFAULT_SERVICE_ACCOUNT);
    let sid = check_who(plat, account)?;
    let paths = Paths::new(helper_dir.to_path_buf());
    let url = args.forge_url.as_deref().unwrap_or(DEFAULT_FORGE_URL);
    let data = args
        .forge_data_dir
        .clone()
        .unwrap_or_else(|| layout.default_data_dir().display().to_string());
    let app = args
        .forge_app_dir
        .clone()
        .unwrap_or_else(|| layout.default_app_dir().display().to_string());
    let profile = args.forge_profile.clone().unwrap_or_else(|| {
        layout
            .user_profile
            .parent()
            .unwrap_or(&layout.user_profile)
            .join(account_name_part(account))
            .display()
            .to_string()
    });
    let existing = Config::load(&paths.config()).ok();
    let mut cfg = Config::configured(existing, url, &sid, vec![data, app], Some(profile))
        .map_err(|e| e.to_string())?;
    cfg.installed_commit = args.commit.clone();
    let key = stdin_key
        .map(|k| forge_grants::channel::parse_key(&squeeze(k)))
        .transpose()
        .map_err(|e| format!("the pairing key: {e}"))?;

    // A key left by an earlier install that can't be decrypted now (another account, a reset password, a repaired key
    // store) is not silently kept: it is dropped, so the helper pairs again at its start.
    let mut stale = None;
    if cfg.key.is_some() {
        if let Err(why) = cfg.pairing_key(protector) {
            stale = Some(why.to_string());
            cfg.key = None;
        }
    }
    // The key is encrypted before the first change: when the encryption fails nothing was installed or written.
    let mut paired = cfg.key.is_some();
    if let Some(key) = key {
        cfg.set_pairing_key(&key, protector)
            .map_err(|e| e.to_string())?;
        paired = true;
    }

    // Changes from here on.
    let exe = layout.exe();
    let copied = !same_path(src_exe, &exe);
    if copied {
        std::fs::create_dir_all(layout.program_dir())
            .map_err(|e| format!("{}: {e}", layout.program_dir().display()))?;
        std::fs::copy(src_exe, &exe).map_err(|e| {
            format!(
                "can't write {}: {e} (if the helper is running, quit it from its tray icon first)",
                exe.display()
            )
        })?;
    }
    let mut warnings = vec![];
    if let Some(why) = stale {
        warnings.push(format!(
            "the pairing key of the earlier install can't be decrypted ({why}); it was removed and the helper will pair again"
        ));
    }
    if key.is_none() && !paired {
        if let Some(text) = prompt().filter(|t| !t.trim().is_empty()) {
            match forge_grants::channel::parse_key(&squeeze(&text))
                .map_err(|e| e.to_string())
                .and_then(|k| cfg.set_pairing_key(&k, protector).map_err(|e| e.to_string()))
            {
                Ok(()) => paired = true,
                Err(e) => warnings.push(format!(
                    "the pairing key was not accepted ({e}); pair later with `forge-grant-helper pair`"
                )),
            }
        }
    }
    cfg.save(&paths.config())
        .map_err(|e| format!("writing {}: {e}", paths.config().display()))?;
    if !reg.set(&run_command(&exe, helper_dir, layout)) {
        return Err("can't write the Run entry in HKCU".into());
    }
    Ok(InstallOutcome {
        exe,
        config: paths.config(),
        grantee_sid: sid,
        copied,
        paired,
        warnings,
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UninstallOutcome {
    pub removed: Vec<String>,
    /// What is left for the user to do.
    pub notes: Vec<String>,
    /// A renamed copy of the running binary that still has to be deleted after the process exits.
    pub leftover: Option<PathBuf>,
}

/// The file part of an uninstall, after every grant was revoked (`all_revoked`): the Run entry always, the config,
/// the store and the installed binary only when nothing is left that needs them. The audit file stays.
pub fn uninstall_files(
    layout: &Layout,
    paths: &Paths,
    reg: &dyn RunEntry,
    all_revoked: bool,
) -> UninstallOutcome {
    let mut out = UninstallOutcome::default();
    if reg.delete() {
        out.removed.push("the Run entry".into());
    }
    if !all_revoked {
        out.notes.push(
            "config, store and binary were kept: some cleanups still need you (see the audit)"
                .into(),
        );
        return out;
    }
    for (what, f) in [("the config", paths.config()), ("the store", paths.store())] {
        if f.exists() {
            match std::fs::remove_file(&f) {
                Ok(()) => out.removed.push(what.into()),
                Err(e) => out.notes.push(format!("can't remove {}: {e}", f.display())),
            }
        }
    }
    let exe = layout.exe();
    if exe.exists() {
        match std::fs::remove_file(&exe) {
            Ok(()) => out.removed.push("the installed binary".into()),
            Err(_) => {
                // A running exe can be renamed but not deleted: park it and let the caller delete it later.
                let parked = exe.with_extension("exe.old");
                let _ = std::fs::remove_file(&parked);
                match std::fs::rename(&exe, &parked) {
                    Ok(()) => {
                        out.removed
                            .push("the installed binary (deleted once this process exits)".into());
                        out.leftover = Some(parked);
                    }
                    Err(e) => out.notes.push(format!(
                        "can't remove {}: {e}; quit the helper from its tray icon and delete it",
                        exe.display()
                    )),
                }
            }
        }
    }
    if out.leftover.is_none() {
        let _ = std::fs::remove_dir(layout.program_dir());
    }
    out
}
