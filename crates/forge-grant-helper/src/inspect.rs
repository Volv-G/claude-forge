//! Target inspection (6.2): lexical check, canonicalisation through the opened object, facts and classification. The
//! helper's classification is authoritative; Forge's estimate is only a hint.

use crate::config::Config;
use crate::security::{RefBase, Resolved, Security};
use crate::tree;
use forge_grants::policy::{classify, Classification, DANGEROUS_ENTRIES};
use forge_grants::{GrantRequest, Mode, Reference, Risk, TargetFacts, WinPath};

/// The policy's reference folders: the user's (from the system) plus Forge's data and app folders and the forge
/// account's profile (from the helper's own config).
pub fn reference(cfg: &Config, base: &RefBase) -> Reference {
    Reference {
        profiles_dirs: base.profiles_dirs.clone(),
        user: Some(base.user.clone()),
        system_dirs: base.system_dirs.clone(),
        forge_dirs: cfg
            .forge_dirs
            .iter()
            .filter_map(|p| WinPath::parse(p).ok())
            .collect(),
        forge_profile: cfg
            .forge_profile
            .as_deref()
            .and_then(|p| WinPath::parse(p).ok()),
        appdata_allow: vec![],
    }
}

/// A request after inspection.
#[derive(Debug, Clone)]
pub struct Inspected {
    pub requested: WinPath,
    pub resolved: Resolved,
    pub canonical: WinPath,
    pub facts: TargetFacts,
    pub class: Classification,
    /// Links (junctions, symlinks) inside the target that the scan counted and does not follow.
    pub links: u64,
}

impl Inspected {
    pub fn risk(&self) -> Risk {
        self.class.risk
    }
}

/// Inspect a request. `Err` is a refusal that never reaches a dialog (bad path, missing target, wrong volume): the
/// message is shown to the agent and written to the audit. A Forbidden classification is `Ok` with
/// `risk() == Forbidden`.
pub fn inspect_request(
    sec: &dyn Security,
    refs: &Reference,
    req: &GrantRequest,
) -> Result<Inspected, String> {
    let mode = req.access.mode();
    let requested = WinPath::parse(req.access.path()).map_err(|e| e.to_string())?;
    let resolved = sec
        .resolve(&requested.to_string())
        .map_err(|e| e.to_string())?;
    // Stage 1 again on the canonical path.
    let canonical = WinPath::parse(&resolved.canonical)
        .map_err(|e| format!("the resolved path {}: {e}", resolved.canonical))?;
    // A file with several hard links is refused for every grant: the canonical name is only the name it was opened
    // by, so a hard link to a secret file would classify by its harmless name, and the ACE lands on the shared
    // security descriptor.
    if !resolved.is_dir {
        let info = sec
            .inspect(&resolved.canonical)
            .map_err(|e| e.to_string())?;
        if info.hard_links > 1 {
            return Err("this file has several hard links; ask for its folder instead".to_string());
        }
    }
    let mut facts = TargetFacts {
        resolved_elsewhere: !canonical.same(&requested),
        is_dir: Some(resolved.is_dir),
        ..TargetFacts::default()
    };
    // Classify once without the scan: a Forbidden target needs no tree walk (and none of its files are read).
    let first = classify(&canonical, mode, refs, &facts);
    if first.risk == Risk::Forbidden {
        return Ok(Inspected {
            requested,
            resolved,
            canonical,
            facts,
            class: first,
            links: 0,
        });
    }
    let mut links = 0;
    if resolved.is_dir {
        let s = tree::scan(
            sec,
            &resolved.canonical,
            DANGEROUS_ENTRIES,
            mode == Mode::Write,
        );
        facts.entries = Some(s.entries);
        facts.has_git = s.has_git;
        facts.has_scripts = s.has_scripts;
        links = s.links;
    }
    let class = classify(&canonical, mode, refs, &facts);
    Ok(Inspected {
        requested,
        resolved,
        canonical,
        facts,
        class,
        links,
    })
}
