//! The pure planner of a backlog: given its state and the surroundings, which items start,
//! block, unblock or skip. It decides; the driver applies the effects and plans again
//! (docs/design/backlog.md, section 5.1; the same split as `engine/sched.rs`).

use super::model::*;
use std::collections::{BTreeMap, BTreeSet};

/// What the planner needs to know besides the backlog.
#[derive(Debug, Clone)]
pub struct Env {
    /// Free permits of the global agent semaphore (used with `yield_to_interactive`).
    pub free_agent_slots: usize,
    /// Checkouts occupied by running and merging items of the project's OTHER backlogs:
    /// checkout -> `#<item> in backlog <id>`. The backlog's own are computed from its items.
    pub busy_checkouts: BTreeMap<String, String>,
    /// Unmerged backlog-created worktrees (all backlogs of the project) at the moment.
    pub worktrees_open: usize,
    /// Ids of the project's existing worktrees: an item whose worktree exists (a retry) adopts it
    /// and neither needs room under `max_worktrees` nor adds to it.
    pub worktrees_existing: BTreeSet<String>,
    /// Cost of the backlog so far; compared with `budget_usd`.
    pub spent: f64,
    /// A Claude usage hold blocks new agent work: no item starts (docs/design/usage-limits.md section 6.6).
    pub usage_held: bool,
}

impl Default for Env {
    fn default() -> Env {
        Env { free_agent_slots: usize::MAX, busy_checkouts: BTreeMap::new(), worktrees_open: 0, worktrees_existing: BTreeSet::new(), spent: 0.0, usage_held: false }
    }
}

/// A change the planner asks for. Returned in a deterministic order: by priority, position, id.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    Start { item: String, attempt: u32 },
    Block { item: String, waiting_on: String },
    Unblock { item: String },
    Skip { item: String, reason: String },
    Ask { item: String, question: String },
    Merge { item: String },
    PauseBacklog { reason: String },
    Finish,
}

/// The checkout an item works in: the main workspace or one worktree id.
pub fn checkout_of(b: &Backlog, item: &Item) -> String {
    match &item.place {
        Place::Main => "main".into(),
        Place::Worktree { id } => id.clone(),
        Place::NewWorktree { worker, name } => format!("{worker}/{}", name.clone().unwrap_or_else(|| default_worktree_name(&b.id, &item.id))),
    }
}

/// `<backlog>-<item>`: the default name of a new worktree.
pub fn default_worktree_name(backlog: &str, item: &str) -> String {
    format!("{backlog}-{item}")
}

/// Items in start order: `(priority, position, id)`.
pub fn start_order(b: &Backlog) -> Vec<&Item> {
    let mut v: Vec<&Item> = b.items.values().collect();
    v.sort_by(|x, y| (x.priority, x.position, &x.id).cmp(&(y.priority, y.position, &y.id)));
    v
}

enum DepVerdict {
    Ready,
    Wait(String),
    Skip(String),
}

fn status_word(s: ItemStatus) -> &'static str {
    match s {
        ItemStatus::Failed => "failed",
        ItemStatus::Cancelled => "cancelled",
        _ => "skipped",
    }
}

fn dep_verdict(b: &Backlog, item: &Item) -> DepVerdict {
    let mut waits: Vec<String> = Vec::new();
    let mut skip: Option<String> = None;
    for d in &item.deps {
        let Some(dep) = b.items.get(&d.item) else {
            waits.push(format!("unknown item #{}", d.item));
            continue;
        };
        match dep.status {
            ItemStatus::Succeeded => {}
            ItemStatus::Failed | ItemStatus::Cancelled | ItemStatus::Skipped => match d.on_fail {
                DepFail::Run => {}
                DepFail::Skip => {
                    skip.get_or_insert_with(|| format!("dependency #{} {}", d.item, status_word(dep.status)));
                }
                DepFail::Wait => waits.push(format!("#{} {}", d.item, status_word(dep.status))),
            },
            _ => waits.push(format!("#{}", d.item)),
        }
    }
    if let Some(r) = skip {
        DepVerdict::Skip(r)
    } else if waits.is_empty() {
        DepVerdict::Ready
    } else {
        DepVerdict::Wait(format!("waiting for {}", waits.join(", ")))
    }
}

/// Decide against one snapshot. The driver applies the effects and plans again until nothing
/// changes any more, so dependents of an item skipped here are handled in the next round.
pub fn plan(b: &Backlog, env: &Env) -> Vec<Effect> {
    if b.state == BacklogState::Stopped {
        return Vec::new();
    }
    let mut effects = Vec::new();
    let mut may_start = b.state == BacklogState::Active;
    if may_start && b.settings.budget_usd.is_some_and(|limit| env.spent > limit) {
        effects.push(Effect::PauseBacklog { reason: "budget".into() });
        may_start = false;
    }
    // Running items keep their runs (which wait in place); queued ones wait for the hold to go.
    if env.usage_held {
        may_start = false;
    }
    let mut occupied: BTreeMap<String, String> = env.busy_checkouts.clone();
    let mut running = 0u32;
    let mut lanes: BTreeMap<&str, u32> = BTreeMap::new();
    for i in b.items.values().filter(|i| i.status.occupies_checkout()) {
        occupied.insert(checkout_of(b, i), format!("#{} in backlog {}", i.id, b.id));
        // Waiting for a human review: its checkout stays busy, its concurrency and lane slot are free.
        if i.awaiting_review.is_some() && i.status == ItemStatus::Running {
            continue;
        }
        running += 1;
        if let Some(l) = &i.lane {
            *lanes.entry(l).or_default() += 1;
        }
    }
    let mut slots = if b.settings.yield_to_interactive { env.free_agent_slots } else { usize::MAX };
    let mut worktrees = env.worktrees_open;

    for item in start_order(b) {
        if !matches!(item.status, ItemStatus::Queued | ItemStatus::Blocked) {
            continue;
        }
        let blocked = |reason: String, effects: &mut Vec<Effect>| {
            if item.status != ItemStatus::Blocked || item.blocked_by.as_deref() != Some(reason.as_str()) {
                effects.push(Effect::Block { item: item.id.clone(), waiting_on: reason });
            }
        };
        match dep_verdict(b, item) {
            DepVerdict::Skip(reason) => {
                effects.push(Effect::Skip { item: item.id.clone(), reason });
                continue;
            }
            DepVerdict::Wait(reason) => {
                blocked(reason, &mut effects);
                continue;
            }
            DepVerdict::Ready => {}
        }
        let checkout = checkout_of(b, item);
        if let Some(holder) = occupied.get(&checkout) {
            blocked(format!("checkout busy ({holder})"), &mut effects);
            continue;
        }
        let new_worktree = matches!(item.place, Place::NewWorktree { .. }) && !env.worktrees_existing.contains(&checkout);
        if new_worktree && worktrees >= b.settings.max_worktrees as usize {
            blocked("worktree limit".into(), &mut effects);
            continue;
        }
        let lane_full = item.lane.as_deref().is_some_and(|l| lanes.get(l).copied().unwrap_or(0) >= b.settings.lanes.get(l).copied().unwrap_or(1));
        if !may_start || running >= b.settings.max_concurrency || lane_full || slots == 0 {
            // Ready, but a limit holds it back: it waits as `Queued`.
            if item.status == ItemStatus::Blocked {
                effects.push(Effect::Unblock { item: item.id.clone() });
            }
            continue;
        }
        effects.push(Effect::Start { item: item.id.clone(), attempt: item.attempts.len() as u32 + 1 });
        running += 1;
        occupied.insert(checkout, format!("#{} in backlog {}", item.id, b.id));
        if let Some(l) = &item.lane {
            *lanes.entry(l).or_default() += 1;
        }
        slots = slots.saturating_sub(1);
        if new_worktree {
            worktrees += 1;
        }
    }
    if effects.is_empty() && b.state == BacklogState::Active && b.derived_state() == DerivedState::Done {
        effects.push(Effect::Finish);
    }
    effects
}

/// The item is queued and everything it depends on is satisfied (limits may still hold it back).
pub fn item_ready(b: &Backlog, item: &Item) -> bool {
    item.status == ItemStatus::Queued && matches!(dep_verdict(b, item), DepVerdict::Ready)
}

/// A dependency cycle among the items' explicit dependencies, as the ids along it.
pub fn find_cycle<'a>(deps: &BTreeMap<&'a str, Vec<&'a str>>) -> Option<Vec<String>> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        Visiting,
        Done,
    }
    fn visit<'a>(n: &'a str, deps: &BTreeMap<&'a str, Vec<&'a str>>, marks: &mut BTreeMap<&'a str, Mark>, path: &mut Vec<&'a str>) -> Option<Vec<String>> {
        match marks.get(n) {
            Some(Mark::Done) => return None,
            Some(Mark::Visiting) => {
                let start = path.iter().position(|p| *p == n).unwrap_or(0);
                let mut cycle: Vec<String> = path[start..].iter().map(|s| s.to_string()).collect();
                cycle.push(n.to_string());
                return Some(cycle);
            }
            None => {}
        }
        marks.insert(n, Mark::Visiting);
        path.push(n);
        for d in deps.get(n).into_iter().flatten() {
            if deps.contains_key(d) {
                if let Some(c) = visit(d, deps, marks, path) {
                    return Some(c);
                }
            }
        }
        path.pop();
        marks.insert(n, Mark::Done);
        None
    }
    let mut marks = BTreeMap::new();
    for n in deps.keys() {
        if let Some(c) = visit(n, deps, &mut marks, &mut Vec::new()) {
            return Some(c);
        }
    }
    None
}

/// Check that `deps` (item -> its dependencies) names only known items and has no cycle.
pub fn check_deps(deps: &BTreeMap<&str, Vec<&str>>) -> Result<(), String> {
    let known: BTreeSet<&str> = deps.keys().copied().collect();
    for (item, ds) in deps {
        for d in ds {
            if !known.contains(d) {
                return Err(format!("item `{item}` depends on unknown item `{d}`"));
            }
            if d == item {
                return Err(format!("item `{item}` depends on itself"));
            }
        }
    }
    match find_cycle(deps) {
        Some(c) => Err(format!("dependency cycle: {}", c.join(" -> "))),
        None => Ok(()),
    }
}

/// [`check_deps`] over a backlog's items.
pub fn check_backlog_deps(b: &Backlog) -> Result<(), String> {
    let deps: BTreeMap<&str, Vec<&str>> = b.items.values().map(|i| (i.id.as_str(), i.deps.iter().map(|d| d.item.as_str()).collect())).collect();
    check_deps(&deps)
}

#[cfg(test)]
mod tests;
