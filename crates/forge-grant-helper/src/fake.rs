//! An in-memory [`Security`] backend: a tree of nodes with owners, DACLs (reduced to what the helper cares about),
//! protected flags, hard links and junctions. It exists for the default test suite (no elevation, no real ACL
//! changes); the real Win32 calls are exercised by the ignored suites.

use crate::security::*;
use forge_grants::policy::UserFolders;
use forge_grants::WinPath;
use std::{collections::BTreeMap, sync::Mutex};

/// The ACE kinds the helper adds and the fake tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FakeMask {
    Read,
    Modify,
    OwnerRights,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeAce {
    pub sid: String,
    pub mask: FakeMask,
    pub inherited: bool,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub path: String,
    pub kind: Kind,
    pub owner: String,
    pub protected: bool,
    pub hard_links: u32,
    pub aces: Vec<FakeAce>,
    /// The user has access through the DACL (false: forge made it with its own protected DACL).
    pub user_access: bool,
    /// A junction or symlink points here.
    pub target: Option<String>,
}

struct Inner {
    nodes: BTreeMap<String, Node>,
    base: RefBase,
    refused: BTreeMap<String, String>,
    fail_set: Vec<String>,
    log: Vec<String>,
}

pub struct FakeSecurity {
    user: String,
    inner: Mutex<Inner>,
}

fn key(p: &str) -> String {
    p.replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

fn parent_of(p: &str) -> Option<String> {
    p.trim_end_matches('\\')
        .rsplit_once('\\')
        .map(|(a, _)| a.to_string())
}

impl FakeSecurity {
    /// A fake with the profile `C:\Users\alice` as the user's, `C:\Windows`, `C:\Program Files` etc. as system folders.
    pub fn new(user_sid: &str) -> FakeSecurity {
        let p = |s: &str| WinPath::parse(s).unwrap();
        let base = RefBase {
            profiles_dirs: vec![p("C:\\Users")],
            user: UserFolders::defaults(p("C:\\Users\\alice")),
            system_dirs: vec![
                p("C:\\Windows"),
                p("C:\\Program Files"),
                p("C:\\Program Files (x86)"),
                p("C:\\ProgramData"),
            ],
        };
        FakeSecurity {
            user: user_sid.to_string(),
            inner: Mutex::new(Inner {
                nodes: BTreeMap::new(),
                base,
                refused: BTreeMap::new(),
                fail_set: vec![],
                log: vec![],
            }),
        }
    }

    pub fn set_base(&self, base: RefBase) {
        self.inner.lock().unwrap().base = base;
    }

    fn add(&self, path: &str, kind: Kind, owner: &str) {
        let mut i = self.inner.lock().unwrap();
        // Parents exist implicitly as folders owned by the user.
        let mut cur = parent_of(path);
        while let Some(par) = cur {
            if par.len() <= 2 || i.nodes.contains_key(&key(&par)) {
                break;
            }
            i.nodes.insert(
                key(&par),
                Node {
                    path: par.clone(),
                    kind: Kind::Dir,
                    owner: self.user.clone(),
                    protected: false,
                    hard_links: 1,
                    aces: vec![],
                    user_access: true,
                    target: None,
                },
            );
            cur = parent_of(&par);
        }
        i.nodes.insert(
            key(path),
            Node {
                path: path.to_string(),
                kind,
                owner: owner.to_string(),
                protected: false,
                hard_links: 1,
                aces: vec![],
                user_access: true,
                target: None,
            },
        );
    }

    pub fn add_dir(&self, path: &str) {
        let u = self.user.clone();
        self.add(path, Kind::Dir, &u);
    }

    pub fn add_file(&self, path: &str) {
        let u = self.user.clone();
        self.add(path, Kind::File, &u);
    }

    /// An object owned by `owner` (the grantee, to simulate what forge created during a write grant).
    pub fn add_owned(&self, path: &str, kind: Kind, owner: &str) {
        self.add(path, kind, owner);
    }

    pub fn add_junction(&self, path: &str, target: &str) {
        let u = self.user.clone();
        self.add(path, Kind::Reparse, &u);
        self.inner
            .lock()
            .unwrap()
            .nodes
            .get_mut(&key(path))
            .unwrap()
            .target = Some(target.to_string());
    }

    /// Edit a node.
    pub fn edit(&self, path: &str, f: impl FnOnce(&mut Node)) {
        let mut i = self.inner.lock().unwrap();
        f(i.nodes.get_mut(&key(path)).expect("no such node"));
    }

    pub fn node(&self, path: &str) -> Option<Node> {
        self.inner.lock().unwrap().nodes.get(&key(path)).cloned()
    }

    pub fn exists(&self, path: &str) -> bool {
        self.node(path).is_some()
    }

    /// Make `resolve` refuse this path (network, FAT).
    pub fn refuse(&self, path: &str, why: &str) {
        self.inner
            .lock()
            .unwrap()
            .refused
            .insert(key(path), why.to_string());
    }

    /// Make `set_grantee` fail with access denied on this path.
    pub fn fail_set_on(&self, path: &str) {
        self.inner.lock().unwrap().fail_set.push(key(path));
    }

    /// The paths of every node with an ACE of `sid`.
    pub fn with_ace(&self, sid: &str) -> Vec<String> {
        let i = self.inner.lock().unwrap();
        i.nodes
            .values()
            .filter(|n| n.aces.iter().any(|a| a.sid == sid))
            .map(|n| n.path.clone())
            .collect()
    }

    /// Every node's ACE list, sorted by path (to compare before and after byte for byte).
    pub fn snapshot(&self) -> Vec<(String, Vec<FakeAce>, String, bool)> {
        let i = self.inner.lock().unwrap();
        i.nodes
            .values()
            .map(|n| (n.path.clone(), n.aces.clone(), n.owner.clone(), n.protected))
            .collect()
    }

    /// The operations done so far (`set`, `take_over`, `delete`, `rename`, ...), for assertions.
    pub fn log(&self) -> Vec<String> {
        self.inner.lock().unwrap().log.clone()
    }
}

const OWNER_RIGHTS: &str = "S-1-3-4";

impl Security for FakeSecurity {
    fn user_sid(&self) -> String {
        self.user.clone()
    }

    fn resolve(&self, requested: &str) -> SecResult<Resolved> {
        let i = self.inner.lock().unwrap();
        let parts: Vec<&str> = requested.trim_end_matches('\\').split('\\').collect();
        let mut cur = parts[0].to_string();
        for part in &parts[1..] {
            cur = format!("{cur}\\{part}");
            if let Some(n) = i.nodes.get(&key(&cur)) {
                if let Some(t) = &n.target {
                    cur = t.clone();
                }
            }
        }
        if let Some(why) = i.refused.get(&key(&cur)) {
            return Err(SecError::Refused(why.clone()));
        }
        let n = i
            .nodes
            .get(&key(&cur))
            .ok_or_else(|| SecError::NotFound(requested.to_string()))?;
        Ok(Resolved {
            canonical: n.path.clone(),
            is_dir: n.kind == Kind::Dir,
            id: key(&n.path),
        })
    }

    fn reference_base(&self) -> SecResult<RefBase> {
        Ok(self.inner.lock().unwrap().base.clone())
    }

    fn inspect(&self, path: &str) -> SecResult<Info> {
        let i = self.inner.lock().unwrap();
        let n = i
            .nodes
            .get(&key(path))
            .ok_or_else(|| SecError::NotFound(path.to_string()))?;
        Ok(Info {
            kind: n.kind,
            owner: n.owner.clone(),
            dacl_protected: n.protected,
            hard_links: n.hard_links,
            user_access: n.user_access,
            grantee_ace: n.aces.iter().any(|a| a.sid != OWNER_RIGHTS),
        })
    }

    fn list_children(&self, dir: &str) -> SecResult<Vec<Child>> {
        let i = self.inner.lock().unwrap();
        let n = i
            .nodes
            .get(&key(dir))
            .ok_or_else(|| SecError::NotFound(dir.to_string()))?;
        match n.kind {
            Kind::File => return Err(SecError::Other(format!("{dir} is not a folder"))),
            Kind::Reparse => return Err(SecError::Other(format!("{dir} is a reparse point"))),
            Kind::Dir => {}
        }
        if !n.user_access {
            return Err(SecError::AccessDenied(dir.to_string()));
        }
        let me = key(dir);
        Ok(i.nodes
            .values()
            .filter(|c| parent_of(&key(&c.path)).as_deref() == Some(me.as_str()))
            .map(|c| Child {
                path: c.path.clone(),
                kind: c.kind,
            })
            .collect())
    }

    fn explicit_grantee_ace(&self, path: &str, sid: &str) -> SecResult<bool> {
        let i = self.inner.lock().unwrap();
        let n = i
            .nodes
            .get(&key(path))
            .ok_or_else(|| SecError::NotFound(path.to_string()))?;
        Ok(n.aces.iter().any(|a| a.sid == sid && !a.inherited))
    }

    fn set_grantee(
        &self,
        path: &str,
        sid: &str,
        desired: Option<Desired>,
        target: Target<'_>,
    ) -> SecResult<SetOutcome> {
        let mut i = self.inner.lock().unwrap();
        let k = key(path);
        if i.fail_set.contains(&k) {
            return Err(SecError::AccessDenied(path.to_string()));
        }
        let n = i
            .nodes
            .get_mut(&k)
            .ok_or_else(|| SecError::NotFound(path.to_string()))?;
        if let Target::Root { id } = target {
            if id != k {
                return Err(SecError::Other(format!(
                    "{path} is not the object that was checked"
                )));
            }
        }
        if n.kind == Kind::Reparse {
            return Ok(SetOutcome::SkippedReparse);
        }
        if desired.is_some() && target == Target::Child && n.protected {
            return Ok(SetOutcome::SkippedProtected);
        }
        n.aces.retain(|a| a.sid != sid && a.sid != OWNER_RIGHTS);
        if let Some(d) = desired {
            n.aces.push(FakeAce {
                sid: sid.to_string(),
                mask: if d.write {
                    FakeMask::Modify
                } else {
                    FakeMask::Read
                },
                inherited: false,
            });
            if d.write {
                n.aces.push(FakeAce {
                    sid: OWNER_RIGHTS.to_string(),
                    mask: FakeMask::OwnerRights,
                    inherited: false,
                });
            }
        }
        i.log.push(format!(
            "set {path} {}",
            if desired.is_some() { "add" } else { "remove" }
        ));
        Ok(SetOutcome::Done)
    }

    fn take_over(&self, path: &str, user_sid: &str) -> SecResult<()> {
        let mut i = self.inner.lock().unwrap();
        let n = i
            .nodes
            .get_mut(&key(path))
            .ok_or_else(|| SecError::NotFound(path.to_string()))?;
        if !n.user_access {
            return Err(SecError::AccessDenied(path.to_string()));
        }
        n.owner = user_sid.to_string();
        n.aces.clear();
        n.protected = false;
        i.log.push(format!("take_over {path}"));
        Ok(())
    }

    fn delete_reparse(&self, path: &str) -> SecResult<()> {
        let mut i = self.inner.lock().unwrap();
        match i.nodes.get(&key(path)) {
            Some(n) if n.kind == Kind::Reparse => {
                i.nodes.remove(&key(path));
                i.log.push(format!("delete_reparse {path}"));
                Ok(())
            }
            Some(_) => Err(SecError::Other(format!("{path} is not a reparse point"))),
            None => Err(SecError::NotFound(path.to_string())),
        }
    }

    fn delete_entry(&self, path: &str) -> SecResult<()> {
        let mut i = self.inner.lock().unwrap();
        let k = key(path);
        let n = i
            .nodes
            .get(&k)
            .ok_or_else(|| SecError::NotFound(path.to_string()))?;
        if n.kind == Kind::Dir
            && i.nodes
                .values()
                .any(|c| parent_of(&key(&c.path)).as_deref() == Some(k.as_str()))
        {
            return Err(SecError::Other(format!("{path} is not empty")));
        }
        i.nodes.remove(&k);
        i.log.push(format!("delete {path}"));
        Ok(())
    }

    fn rename(&self, path: &str, new_name: &str) -> SecResult<String> {
        let mut i = self.inner.lock().unwrap();
        let old = key(path);
        let parent = parent_of(path).ok_or_else(|| SecError::Other("no parent".into()))?;
        let new_path = format!("{parent}\\{new_name}");
        if i.nodes.contains_key(&key(&new_path)) {
            return Err(SecError::Other(format!("{new_path} exists")));
        }
        let moving: Vec<String> = i
            .nodes
            .keys()
            .filter(|k| **k == old || k.starts_with(&format!("{old}\\")))
            .cloned()
            .collect();
        if moving.is_empty() {
            return Err(SecError::NotFound(path.to_string()));
        }
        for k in moving {
            let mut n = i.nodes.remove(&k).unwrap();
            let rest = n.path[path.trim_end_matches('\\').len()..].to_string();
            n.path = format!("{new_path}{rest}");
            i.nodes.insert(key(&n.path), n);
        }
        i.log.push(format!("rename {path} {new_path}"));
        Ok(new_path)
    }
}
