//! The scheduler of a run: which node can run when, from the stamps of its inputs.

use super::*;

/// An `if` node whose primary output (its first declared one) is falsy: its declared outputs
/// are skipped and `negative` carries true.
pub(super) fn is_negative(rn: &ResolvedNode, outputs: &Map<String, Value>) -> bool {
    rn.kind == NodeKind::If && {
        let primary = rn.declared_outputs.first().map(|o| o.name.as_str()).unwrap_or("");
        !is_truthy(outputs.get(primary))
    }
}

/// A change of the run's record that a scheduler step asks for. The scheduler only decides;
/// `drive_run` applies the effects, in the order they were returned.
pub(super) enum Effect {
    InsertExec(Execution),
}

pub(super) fn apply_effects(run: &RunHandle, effects: Vec<Effect>) {
    for e in effects {
        match e {
            Effect::InsertExec(exec) => run.insert_exec(exec),
        }
    }
}

pub(super) fn set_path(scope: &mut Value, key: &str, v: Value) {
    if !scope.is_object() {
        *scope = json!({});
    }
    scope.as_object_mut().unwrap().insert(key.to_string(), v);
}

/// Truthiness for `enabled` inputs and `if` primaries (`"false"`, `"0"`, `"no"`
/// and empty text are falsy, as outputs often come from shell scripts).
pub(super) fn is_truthy(v: Option<&Value>) -> bool {
    match v {
        None => false,
        Some(Value::String(s)) => {
            let t = s.trim().to_ascii_lowercase();
            !(t.is_empty() || matches!(t.as_str(), "false" | "0" | "no" | "null"))
        }
        Some(v) => truthy(v),
    }
}

/// Provenance of a value: for every `any` node it descends from, that
/// activation's `count` (its wave).
pub(super) type Stamp = BTreeMap<String, u32>;

pub(super) fn merge_stamp(into: &mut Stamp, from: &Stamp) {
    for (k, c) in from {
        let e = into.entry(k.clone()).or_insert(0);
        *e = (*e).max(*c);
    }
}

/// The latest value of one output.
#[derive(Clone)]
pub(super) struct Val {
    /// `None` = skipped.
    pub(super) v: Option<Value>,
    pub(super) stamp: Stamp,
    /// Bumped each time the producing node completes (or is skipped).
    pub(super) seq: u64,
}

pub(super) struct NodeRt {
    pub(super) rn: Arc<ResolvedNode>,
    /// Nodes this node has wires from.
    pub(super) upstream: Vec<String>,
    /// The `exhausted` output of this `any` node is wired somewhere.
    pub(super) exhausted_wired: bool,
    /// Executions created so far (the activation counter).
    pub(super) activations: u32,
    /// Times an `any` node fired (its `count`).
    pub(super) firings: u32,
    /// `any` nodes: non-exempt firings since the last exempt one (equals `firings` without `exempt`).
    pub(super) rounds_since_exempt: u32,
    /// `any` nodes: firings from an `exempt` input over the whole run.
    pub(super) exempt_firings: u32,
    /// Per input: the newest value version already consumed.
    pub(super) consumed: HashMap<String, u64>,
    /// Per `any` node: the newest wave already consumed.
    pub(super) consumed_stamp: Stamp,
    pub(super) running: bool,
    pub(super) run_stamp: Stamp,
    /// The running activation: its id and cancel token (to supersede it), and whether
    /// it was superseded by a newer round of an `any` node.
    pub(super) run_exec: String,
    pub(super) run_cancel: Option<CancellationToken>,
    pub(super) superseded: bool,
    /// Stamp of the last skip, so the same skip isn't recorded again.
    pub(super) last_skip: Option<Stamp>,
    /// An `any` node's current outputs are all skipped.
    pub(super) out_skipped: bool,
    /// Every node upstream of this one (transitively), itself excluded.
    pub(super) ancestors: Vec<String>,
}

pub(super) enum Src {
    Const(Value),
    Missing,
    Skipped(u64, Stamp),
    Value(Value, u64, Stamp),
}

pub(super) enum Step {
    Idle,
    /// Ready, but held back because the run is paused.
    Held,
    /// Advance the consumed marks only (skipped arrivals at an `any` node).
    Consume { consumed: HashMap<String, u64> },
    Skip { reason: String, stamp: Stamp, consumed: HashMap<String, u64> },
    /// An `any` node whose inputs are all skipped: skipped too, unless something upstream may still deliver.
    SkipAny { reason: String, stamp: Stamp, consumed: HashMap<String, u64> },
    Run { inputs: Map<String, Value>, stamp: Stamp, consumed: HashMap<String, u64> },
    Fire { source: String, value: Value, stamp: Stamp, consumed: HashMap<String, u64> },
    Exhaust { stamp: Stamp, consumed: HashMap<String, u64> },
}

pub(super) struct Sched {
    pub(super) nodes: IndexMap<String, NodeRt>,
    pub(super) vals: HashMap<(String, String), Val>,
    pub(super) seq: u64,
    /// Canonical processing order: topological over the graph without feedback edges, ties by id.
    pub(super) order: Vec<String>,
    /// Output values of the pipeline: name -> wire (or literal).
    pub(super) output_values: IndexMap<String, Value>,
}

/// Canonical processing order: topological over the graph without feedback
/// edges (edges into an `any` node from its own cycle), ties broken by id, so
/// scheduling never depends on the order the nodes are declared in.
pub(super) fn canonical_order(rts: &IndexMap<String, NodeRt>) -> Vec<String> {
    let mut succ: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (id, n) in rts {
        for u in &n.upstream {
            if rts.contains_key(u) {
                succ.entry(u.as_str()).or_default().insert(id.as_str());
            }
        }
    }
    let reaches = |from: &str, to: &str| -> bool {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut stack = vec![from];
        while let Some(x) = stack.pop() {
            if x == to {
                return true;
            }
            if seen.insert(x) {
                stack.extend(succ.get(x).into_iter().flatten().copied());
            }
        }
        false
    };
    let mut indeg: BTreeMap<&str, usize> = rts.keys().map(|k| (k.as_str(), 0)).collect();
    let mut fwd: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (id, n) in rts {
        for u in &n.upstream {
            if !rts.contains_key(u) {
                continue;
            }
            let feedback = n.rn.kind == NodeKind::Any && reaches(id, u);
            if !feedback {
                *indeg.get_mut(id.as_str()).unwrap() += 1;
                fwd.entry(u.as_str()).or_default().push(id.as_str());
            }
        }
    }
    let mut ready: BTreeSet<&str> = indeg.iter().filter(|(_, d)| **d == 0).map(|(k, _)| *k).collect();
    let mut order: Vec<String> = Vec::new();
    while let Some(x) = ready.iter().next().copied() {
        ready.remove(x);
        order.push(x.to_string());
        for y in fwd.get(x).into_iter().flatten() {
            let d = indeg.get_mut(y).unwrap();
            *d -= 1;
            if *d == 0 {
                ready.insert(y);
            }
        }
    }
    // Defensive: validation rejects cycles without an `any` node.
    let mut rest: Vec<String> = rts.keys().filter(|k| !order.contains(k)).cloned().collect();
    rest.sort();
    order.extend(rest);
    order
}

impl Sched {
    pub(super) fn build(lib: &dyn ComponentLibrary, spec: &ComponentSpec, arguments: &Value) -> Result<Sched, String> {
        let (nodes, output_values) = spec.as_graph()?;
        let mut rts: IndexMap<String, NodeRt> = IndexMap::new();
        for (id, node) in &nodes {
            let rn = resolve_node(node, lib).map_err(|e| format!("node `{id}`: {e}"))?;
            let mut upstream: Vec<String> = Vec::new();
            for i in &rn.inputs {
                if let InputSource::Wire(w) = &i.source {
                    if !w.is_pipeline() && !upstream.contains(&w.node) {
                        upstream.push(w.node.clone());
                    }
                }
            }
            rts.insert(
                id.clone(),
                NodeRt {
                    rn: Arc::new(rn),
                    upstream,
                    exhausted_wired: false,
                    activations: 0,
                    firings: 0,
                    rounds_since_exempt: 0,
                    exempt_firings: 0,
                    consumed: HashMap::new(),
                    consumed_stamp: Stamp::new(),
                    running: false,
                    run_stamp: Stamp::new(),
                    run_exec: String::new(),
                    run_cancel: None,
                    superseded: false,
                    last_skip: None,
                    out_skipped: false,
                    ancestors: Vec::new(),
                },
            );
        }
        let mut exhausted: Vec<String> = Vec::new();
        for n in rts.values() {
            for i in &n.rn.inputs {
                if let InputSource::Wire(w) = &i.source {
                    if w.output == "exhausted" {
                        exhausted.push(w.node.clone());
                    }
                }
            }
        }
        for v in output_values.values() {
            if let Some(w) = v.as_str().and_then(|s| parse_wire(s).ok()) {
                if w.output == "exhausted" {
                    exhausted.push(w.node);
                }
            }
        }
        for id in exhausted {
            if let Some(n) = rts.get_mut(&id) {
                n.exhausted_wired = true;
            }
        }
        let mut vals = HashMap::new();
        for input in &spec.body.inputs {
            let v = arguments.get(&input.name).cloned().unwrap_or(Value::Null);
            vals.insert((PIPELINE.to_string(), input.name.clone()), Val { v: Some(v), stamp: Stamp::new(), seq: 1 });
        }
        let order = canonical_order(&rts);
        let ids: Vec<String> = rts.keys().cloned().collect();
        for id in &ids {
            let mut seen: BTreeSet<String> = BTreeSet::new();
            let mut stack: Vec<String> = rts[id].upstream.clone();
            while let Some(u) = stack.pop() {
                if u != *id && rts.contains_key(&u) && seen.insert(u.clone()) {
                    stack.extend(rts[&u].upstream.iter().cloned());
                }
            }
            rts.get_mut(id).unwrap().ancestors = seen.into_iter().collect();
        }
        Ok(Sched { nodes: rts, vals, seq: 1, order, output_values })
    }

    pub(super) fn src(&self, def: &InputDef) -> Src {
        match &def.source {
            InputSource::Literal(v) => Src::Const(v.clone()),
            InputSource::Unwired => Src::Const(if def.name == "enabled" { json!(true) } else { def.default.clone().unwrap_or(Value::Null) }),
            InputSource::Wire(w) => match self.vals.get(&(w.node.clone(), w.output.clone())) {
                None => Src::Missing,
                Some(val) => match &val.v {
                    None => Src::Skipped(val.seq, val.stamp.clone()),
                    Some(v) => Src::Value(resolve_path(v, &w.path), val.seq, val.stamp.clone()),
                },
            },
        }
    }

    /// The current wave (firing count) of an `any` node.
    pub(super) fn cur(&self, any: &str) -> u32 {
        self.nodes.get(any).map(|n| n.firings).unwrap_or(0)
    }

    /// A value from an older round of some `any` node than that node is in now.
    pub(super) fn stale(&self, stamp: &Stamp) -> bool {
        stamp.iter().any(|(a, c)| *c < self.cur(a))
    }

    /// Decide what (if anything) a node should do now. Planning only reads the
    /// state (a snapshot of this round); `pending` holds the nodes already known
    /// to act in this round, which a node never runs ahead of.
    pub(super) fn plan(&self, id: &str, paused: bool, pending: &HashSet<String>) -> Step {
        let n = &self.nodes[id];
        if n.running {
            return Step::Idle;
        }
        if n.rn.kind == NodeKind::Any {
            return self.plan_any(id);
        }
        let mut inputs = Map::new();
        let mut consumed = HashMap::new();
        let mut stamps: Vec<Stamp> = Vec::new();
        let mut fresh = false;
        let mut missing = false;
        let mut skip: Option<String> = None;
        // Stamps of the inputs that cause a skip (they must belong to the current round).
        let mut skip_stamps: Vec<Stamp> = Vec::new();
        for def in &n.rn.inputs {
            let default = def.default.clone().unwrap_or(Value::Null);
            match self.src(def) {
                Src::Const(v) => {
                    if def.name == "enabled" && !is_truthy(Some(&v)) {
                        skip.get_or_insert_with(|| "`enabled` is false".into());
                    }
                    inputs.insert(def.name.clone(), coerce(v, Some(def.ty)));
                }
                Src::Missing => {
                    if def.required {
                        missing = true;
                    } else {
                        inputs.insert(def.name.clone(), default);
                    }
                }
                Src::Skipped(seq, st) => {
                    fresh |= seq > n.consumed.get(&def.name).copied().unwrap_or(0);
                    consumed.insert(def.name.clone(), seq);
                    stamps.push(st.clone());
                    if def.required {
                        skip.get_or_insert_with(|| format!("input `{}` is wired to a skipped output", def.name));
                        skip_stamps.push(st);
                    } else {
                        inputs.insert(def.name.clone(), default);
                    }
                }
                Src::Value(v, seq, st) => {
                    fresh |= seq > n.consumed.get(&def.name).copied().unwrap_or(0);
                    consumed.insert(def.name.clone(), seq);
                    if def.name == "enabled" && !is_truthy(Some(&v)) {
                        skip.get_or_insert_with(|| "`enabled` is false".into());
                        skip_stamps.push(st.clone());
                    }
                    stamps.push(st);
                    inputs.insert(def.name.clone(), coerce(v, Some(def.ty)));
                }
            }
        }
        // A node with nothing wired in (only constants) runs once, at the start.
        if !n.rn.inputs.iter().any(|d| matches!(d.source, InputSource::Wire(_))) {
            fresh = n.activations == 0;
        }
        if !fresh {
            return Step::Idle;
        }
        if let Some(reason) = skip {
            // A skipped required input skips the node at once, even if another required
            // input is still missing or from another round: unless a newer round of an
            // `any` node it descends from exists (then wait for that round's value).
            if skip_stamps.iter().any(|s| self.stale(s)) {
                return Step::Idle;
            }
            let mut stamp = Stamp::new();
            stamps.iter().for_each(|s| merge_stamp(&mut stamp, s));
            if n.last_skip.as_ref() == Some(&stamp) {
                return Step::Consume { consumed };
            }
            return Step::Skip { reason, stamp, consumed };
        }
        if missing {
            return Step::Idle;
        }
        // Never run ahead of a direct upstream node that is running or about to act.
        if n.upstream.iter().any(|u| self.nodes.get(u).is_some_and(|x| x.running) || pending.contains(u)) {
            return Step::Idle;
        }
        // Waves: every input that descends from an `any` node must carry the same
        // count for it, which is the current one: never an older round.
        let mut counts: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
        for st in &stamps {
            for (k, c) in st {
                counts.entry(k.clone()).or_default().insert(*c);
            }
        }
        let mut stamp = Stamp::new();
        for (k, set) in &counts {
            if set.len() > 1 {
                return Step::Idle;
            }
            let c = *set.iter().next().unwrap();
            if c < self.cur(k) || c < n.consumed_stamp.get(k).copied().unwrap_or(0) {
                return Step::Idle;
            }
            stamp.insert(k.clone(), c);
        }
        if paused {
            return Step::Held;
        }
        Step::Run { inputs, stamp, consumed }
    }

    /// Can this `any` node still fire from `input`? Exempt inputs have their own budget
    /// (`max_exempt`); the others count the firings since the last exempt one.
    pub(super) fn can_fire_from(&self, id: &str, input: &str) -> bool {
        let n = &self.nodes[id];
        let NodeImpl::Any(a) = &n.rn.imp else { return false };
        if a.is_exempt(input) {
            n.exempt_firings < a.max_exempt()
        } else {
            n.rounds_since_exempt < a.max_activations
        }
    }

    /// The state a parked run keeps (design section 6): every value and every node's counters.
    pub(super) fn checkpoint(&self) -> Checkpoint {
        let mut vals: Vec<CheckpointVal> = self
            .vals
            .iter()
            .map(|((node, output), v)| CheckpointVal { node: node.clone(), output: output.clone(), value: v.v.clone(), stamp: v.stamp.clone(), seq: v.seq })
            .collect();
        vals.sort_by(|a, b| (&a.node, &a.output).cmp(&(&b.node, &b.output)));
        let nodes = self
            .nodes
            .iter()
            .map(|(id, n)| {
                let cp = NodeCheckpoint {
                    activations: n.activations,
                    firings: n.firings,
                    exempt_firings: n.exempt_firings,
                    rounds_since_exempt: n.rounds_since_exempt,
                    consumed: n.consumed.iter().map(|(k, v)| (k.clone(), *v)).collect(),
                    consumed_stamp: n.consumed_stamp.clone(),
                    last_skip: n.last_skip.clone(),
                    out_skipped: n.out_skipped,
                    running: n.running,
                    run_stamp: n.run_stamp.clone(),
                    run_exec: n.run_exec.clone(),
                };
                (id.clone(), cp)
            })
            .collect();
        Checkpoint { at: Utc::now(), seq: self.seq, vals, nodes }
    }

    /// Put a checkpoint back into a scheduler built from the same spec.
    pub(super) fn restore(&mut self, cp: &Checkpoint) -> Result<(), String> {
        for id in cp.nodes.keys() {
            if !self.nodes.contains_key(id) {
                return Err(format!("the checkpoint names node `{id}`, which the pipeline doesn't have"));
            }
        }
        self.seq = cp.seq;
        for v in &cp.vals {
            self.vals.insert((v.node.clone(), v.output.clone()), Val { v: v.value.clone(), stamp: v.stamp.clone(), seq: v.seq });
        }
        for (id, c) in &cp.nodes {
            let n = self.nodes.get_mut(id).unwrap();
            n.activations = c.activations;
            n.firings = c.firings;
            n.exempt_firings = c.exempt_firings;
            n.rounds_since_exempt = c.rounds_since_exempt;
            n.consumed = c.consumed.iter().map(|(k, v)| (k.clone(), *v)).collect();
            n.consumed_stamp = c.consumed_stamp.clone();
            n.last_skip = c.last_skip.clone();
            n.out_skipped = c.out_skipped;
            n.running = c.running;
            n.run_stamp = c.run_stamp.clone();
            n.run_exec = c.run_exec.clone();
            n.run_cancel = None;
            n.superseded = false;
        }
        Ok(())
    }

    /// For a `human_review` node: can every `any` node that consumes its `feedback` still fire
    /// from that input? (Not wired at all: yes.)
    pub(super) fn feedback_room(&self, id: &str) -> FeedbackRoom {
        let mut room = FeedbackRoom::default();
        if self.nodes.get(id).is_none_or(|n| n.rn.kind != NodeKind::HumanReview) {
            return room;
        }
        for (any_id, n) in &self.nodes {
            let NodeImpl::Any(a) = &n.rn.imp else { continue };
            for def in &n.rn.inputs {
                let InputSource::Wire(w) = &def.source else { continue };
                if w.node == id && w.output == "feedback" {
                    room.rounds = room.rounds.max(if a.is_exempt(&def.name) { a.max_exempt() } else { a.max_activations });
                    if !self.can_fire_from(any_id, &def.name) {
                        room.open = false;
                    }
                }
            }
        }
        room
    }

    pub(super) fn plan_any(&self, id: &str) -> Step {
        let n = &self.nodes[id];
        let mut skip_enabled: Option<String> = None;
        // Everything seen (to consume) vs. only arrivals to drop/ignore.
        let mut consumed: HashMap<String, u64> = HashMap::new();
        let mut seen: HashMap<String, u64> = HashMap::new();
        let mut best: Option<(u64, String, Value, Stamp)> = None;
        let mut skipped_stamp = Stamp::new();
        let (mut all_skipped, mut any_wire) = (true, false);
        for def in &n.rn.inputs {
            if def.name == "enabled" {
                match self.src(def) {
                    Src::Const(v) | Src::Value(v, ..) => {
                        if !is_truthy(Some(&v)) {
                            skip_enabled = Some("`enabled` is false".into());
                        }
                    }
                    Src::Skipped(..) => skip_enabled = Some("`enabled` is wired to a skipped output".into()),
                    Src::Missing => {
                        if def.required {
                            return Step::Idle;
                        }
                    }
                }
                continue;
            }
            if !matches!(def.source, InputSource::Wire(_)) {
                continue;
            }
            any_wire = true;
            let done = n.consumed.get(&def.name).copied().unwrap_or(0);
            match self.src(def) {
                Src::Const(_) => {}
                Src::Missing => all_skipped = false,
                Src::Skipped(seq, st) => {
                    seen.insert(def.name.clone(), seq);
                    merge_stamp(&mut skipped_stamp, &st);
                    if seq > done {
                        consumed.insert(def.name.clone(), seq);
                    }
                }
                Src::Value(v, seq, st) => {
                    all_skipped = false;
                    if seq > done {
                        // An arrival from an older round of this very node is dropped: it
                        // neither fires the node nor uses an activation slot.
                        if st.get(id).is_some_and(|c| *c < n.firings) {
                            consumed.insert(def.name.clone(), seq);
                        } else if best.as_ref().is_none_or(|b| seq < b.0) {
                            best = Some((seq, def.name.clone(), v, st));
                        }
                    }
                }
            }
        }
        if let Some((seq, name, value, stamp)) = best {
            consumed.insert(name.clone(), seq);
            if let Some(reason) = skip_enabled {
                return Step::Skip { reason, stamp, consumed };
            }
            if !self.can_fire_from(id, &name) {
                return Step::Exhaust { stamp, consumed };
            }
            return Step::Fire { source: name, value, stamp, consumed };
        }
        // Skipped only when no input can deliver any more: every input has been
        // skipped and (checked by the scheduler) nothing upstream is running or ready.
        if all_skipped && any_wire && !n.out_skipped {
            return Step::SkipAny { reason: "every input was skipped".into(), stamp: skipped_stamp, consumed: seen };
        }
        if !consumed.is_empty() {
            return Step::Consume { consumed };
        }
        Step::Idle
    }

    /// Is anything upstream of this `any` node running or about to act?
    pub(super) fn ancestors_busy(&self, id: &str, pending: &HashSet<String>) -> bool {
        self.nodes[id].ancestors.iter().any(|a| self.nodes[a].running || pending.contains(a))
    }

    /// Start an activation of a node.
    pub(super) fn begin(&mut self, id: &str, stamp: Stamp, consumed: HashMap<String, u64>, token: CancellationToken) -> (String, Arc<ResolvedNode>, Vec<Effect>) {
        self.take(id, consumed, &stamp);
        let n = self.nodes.get_mut(id).unwrap();
        n.activations += 1;
        n.running = true;
        n.run_stamp = stamp;
        n.run_cancel = Some(token);
        n.superseded = false;
        n.last_skip = None;
        let (activation, rn) = (n.activations, n.rn.clone());
        let exec = self.new_exec(id, activation);
        let exec_id = exec.id.clone();
        self.nodes.get_mut(id).unwrap().run_exec = exec_id.clone();
        (exec_id, rn, vec![Effect::InsertExec(exec)])
    }

    /// An `any` node just fired round `count`: activations still running on an
    /// older round of it are obsolete. Cancel them (they end `superseded`); `before_cancel`
    /// gets each victim's execution id just before its token fires.
    pub(super) fn supersede(&mut self, any: &str, count: u32, mut before_cancel: impl FnMut(&str)) -> Vec<String> {
        let mut out = Vec::new();
        for (id, n) in self.nodes.iter_mut() {
            if n.running && n.run_stamp.get(any).is_some_and(|c| *c < count) {
                n.superseded = true;
                before_cancel(&n.run_exec);
                if let Some(t) = &n.run_cancel {
                    t.cancel();
                }
                out.push(format!("{} ({id})", n.run_exec));
            }
        }
        out
    }

    /// Cancel everything in flight (a guard tripped).
    pub(super) fn cancel_all(&self) {
        for n in self.nodes.values().filter(|n| n.running) {
            if let Some(t) = &n.run_cancel {
                t.cancel();
            }
        }
    }

    /// A superseded activation ended: discard its outputs.
    pub(super) fn discard(&mut self, id: &str) {
        let n = self.nodes.get_mut(id).unwrap();
        n.running = false;
        n.superseded = false;
        n.run_cancel = None;
    }

    /// Nothing is ready or running. Nodes that never ran and still wait for a
    /// required input nobody produced are skipped ("inputs never arrived"), so
    /// normal skip propagation resolves everything downstream. Returns whether
    /// anything changed.
    pub(super) fn resolve_unarrived(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        for id in self.order.clone() {
            let n = &self.nodes[&id];
            if n.running || n.activations > 0 {
                continue;
            }
            let wired: Vec<&InputDef> = n.rn.inputs.iter().filter(|d| matches!(d.source, InputSource::Wire(_))).collect();
            if !wired.iter().any(|d| d.required && matches!(self.src(d), Src::Missing)) {
                continue;
            }
            let mut stamp = Stamp::new();
            for d in &wired {
                if let Src::Value(_, _, st) | Src::Skipped(_, st) = self.src(d) {
                    merge_stamp(&mut stamp, &st);
                }
            }
            effects.extend(self.skip(&id, Some("inputs never arrived".into()), stamp, HashMap::new()));
        }
        effects
    }

    pub(super) fn new_exec(&self, id: &str, activation: u32) -> Execution {
        let n = &self.nodes[id];
        let mut e = Execution::new(
            format!("{id}#{activation}"),
            Some(ROOT_EXECUTION_ID.to_string()),
            id.to_string(),
            n.rn.display_name.clone().unwrap_or_else(|| id.to_string()),
            ExecKind::from(n.rn.kind),
        );
        e.activation = activation;
        e.component = n.rn.component.clone();
        e.description = n.rn.description.clone();
        e.depends_on = n.upstream.clone();
        e.max_attempts = n.rn.retries + 1;
        if let NodeImpl::Agent(a) = &n.rn.imp {
            e.agent = Some(AgentInfo { runtime: a.runtime.clone().unwrap_or_else(|| crate::runtime::DEFAULT_RUNTIME.into()), ..Default::default() });
        }
        e
    }

    /// Record the outputs of an activation: `values` maps output name -> value
    /// (absent = skipped).
    pub(super) fn publish(&mut self, id: &str, mut values: HashMap<String, Value>, stamp: &Stamp) {
        self.seq += 1;
        let seq = self.seq;
        let names: Vec<String> = self.nodes[id].rn.outputs.iter().map(|o| o.name.clone()).collect();
        for name in names {
            let v = values.remove(&name);
            self.vals.insert((id.to_string(), name), Val { v, stamp: stamp.clone(), seq });
        }
    }

    /// Update only some outputs (the others keep their latest values).
    pub(super) fn publish_only(&mut self, id: &str, values: HashMap<String, Value>, stamp: &Stamp) {
        self.seq += 1;
        let seq = self.seq;
        for (name, v) in values {
            self.vals.insert((id.to_string(), name), Val { v: Some(v), stamp: stamp.clone(), seq });
        }
    }

    pub(super) fn take(&mut self, id: &str, consumed: HashMap<String, u64>, stamp: &Stamp) {
        let n = self.nodes.get_mut(id).unwrap();
        n.consumed.extend(consumed);
        merge_stamp(&mut n.consumed_stamp, stamp);
    }

    pub(super) fn skip(&mut self, id: &str, reason: Option<String>, stamp: Stamp, consumed: HashMap<String, u64>) -> Vec<Effect> {
        self.take(id, consumed, &stamp);
        let n = self.nodes.get_mut(id).unwrap();
        n.activations += 1;
        n.out_skipped = true;
        n.last_skip = Some(stamp.clone());
        let activation = n.activations;
        let mut e = self.new_exec(id, activation);
        e.status = ExecStatus::Skipped;
        e.skip_reason = reason;
        e.ended_at = Some(Utc::now());
        e.outputs = json!({"enabled": false});
        self.publish(id, HashMap::from([("enabled".to_string(), json!(false))]), &stamp);
        vec![Effect::InsertExec(e)]
    }

    /// An `any` node fires. Returns the error if the activation failed (guard).
    pub(super) fn fire(&mut self, id: &str, step: Step) -> (Option<String>, Vec<Effect>) {
        match step {
            Step::Fire { source, value, mut stamp, consumed } => {
                self.take(id, consumed, &stamp);
                let n = self.nodes.get_mut(id).unwrap();
                n.activations += 1;
                n.firings += 1;
                if matches!(&n.rn.imp, NodeImpl::Any(a) if a.is_exempt(&source)) {
                    n.exempt_firings += 1;
                    n.rounds_since_exempt = 0;
                } else {
                    n.rounds_since_exempt += 1;
                }
                n.out_skipped = false;
                let (activation, count) = (n.activations, n.firings);
                stamp.insert(id.to_string(), count);
                let outputs = json!({"value": value, "source": source, "count": count, "enabled": true});
                let mut e = self.new_exec(id, activation);
                e.status = ExecStatus::Succeeded;
                e.inputs = json!({ source.clone(): value.clone() });
                e.outputs = outputs.clone();
                e.started_at = Some(Utc::now());
                e.ended_at = Some(Utc::now());
                let effects = vec![Effect::InsertExec(e)];
                let values = HashMap::from([
                    ("value".to_string(), value),
                    ("source".to_string(), json!(source)),
                    ("count".to_string(), json!(count)),
                    ("enabled".to_string(), json!(true)),
                ]);
                self.publish(id, values, &stamp);
                (None, effects)
            }
            Step::Exhaust { stamp, consumed } => {
                self.take(id, consumed, &stamp);
                let n = self.nodes.get_mut(id).unwrap();
                n.activations += 1;
                n.out_skipped = !n.exhausted_wired;
                let (activation, wired) = (n.activations, n.exhausted_wired);
                let limit = match &n.rn.imp {
                    NodeImpl::Any(a) if a.exempt.is_empty() => format!("its {} allowed activation(s) (max_activations)", a.max_activations),
                    NodeImpl::Any(a) => format!("its budget ({} round(s) per exempt firing, max_activations; {} exempt firing(s), max_exempt)", a.max_activations, a.max_exempt()),
                    _ => String::new(),
                };
                let mut e = self.new_exec(id, activation);
                e.started_at = Some(Utc::now());
                e.ended_at = Some(Utc::now());
                if wired {
                    e.status = ExecStatus::Succeeded;
                    e.outputs = json!({"exhausted": true, "enabled": true});
                    let values = HashMap::from([("exhausted".to_string(), json!(true)), ("enabled".to_string(), json!(true))]);
                    self.publish_only(id, values, &stamp);
                    (None, vec![Effect::InsertExec(e)])
                } else {
                    e.status = ExecStatus::Failed;
                    let error = format!("`{id}` received an input after {limit}; wire its `exhausted` output to handle this");
                    e.error = Some(error.clone());
                    e.outputs = json!({"enabled": false});
                    let exec_id = e.id.clone();
                    self.publish(id, HashMap::from([("enabled".to_string(), json!(false))]), &stamp);
                    (Some(format!("{exec_id}: {error}")), vec![Effect::InsertExec(e)])
                }
            }
            _ => (None, Vec::new()),
        }
    }

    /// An activation finished: publish its outputs.
    pub(super) fn complete(&mut self, id: &str, outcome: &Outcome) {
        let stamp = {
            let n = self.nodes.get_mut(id).unwrap();
            n.running = false;
            n.run_stamp.clone()
        };
        let mut values: HashMap<String, Value> = HashMap::new();
        if outcome.status == ExecStatus::Succeeded {
            let map = outcome.outputs.as_object().cloned().unwrap_or_default();
            let rn = self.nodes[id].rn.clone();
            let negative = is_negative(&rn, &map);
            for o in &rn.outputs {
                let name = o.name.as_str();
                let declared = rn.declared_outputs.iter().any(|d| d.name == name);
                match name {
                    "enabled" => {
                        values.insert("enabled".into(), json!(true));
                    }
                    "negative" if rn.kind == NodeKind::If => {
                        if negative {
                            values.insert("negative".into(), json!(true));
                        }
                    }
                    // A review's branch outputs exist only for their decision: skipped otherwise.
                    _ if rn.kind == NodeKind::HumanReview && forge_pipeline::REVIEW_BRANCH_OUTPUTS.contains(&name) => {
                        if let Some(v) = map.get(name).filter(|v| !v.is_null()) {
                            values.insert(name.to_string(), v.clone());
                        }
                    }
                    _ if declared && negative => {}
                    _ => {
                        values.insert(name.to_string(), map.get(name).cloned().unwrap_or(Value::Null));
                    }
                }
            }
        } else {
            values.insert("enabled".into(), json!(false));
        }
        self.publish(id, values, &stamp);
    }

    pub(super) fn read_wire(&self, w: &WireRef) -> Value {
        match self.vals.get(&(w.node.clone(), w.output.clone())) {
            Some(Val { v: Some(v), .. }) => resolve_path(v, &w.path),
            _ => Value::Null,
        }
    }

    pub(super) fn outputs(&self) -> (Value, Option<String>) {
        let mut out = Map::new();
        for (k, v) in &self.output_values {
            match v {
                Value::String(s) => match parse_wire(s) {
                    Ok(w) => {
                        out.insert(k.clone(), self.read_wire(&w));
                    }
                    Err(e) => return (Value::Object(out), Some(format!("output `{k}`: {e}"))),
                },
                other => {
                    out.insert(k.clone(), other.clone());
                }
            }
        }
        (Value::Object(out), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forge_pipeline::validate::EmptyLibrary;

const LOOP: &str = r#"
nodes:
  w: { any: { max_activations: 2 }, inputs: { a: f.stdout } }
  f: { task: { script: x }, inputs: { n: w.count } }
"#;

const JOIN2: &str = r#"
nodes:
  w: { any: { max_activations: 3 }, inputs: { a: pipeline_in.x } }
  x: { task: { script: x }, inputs: { n: w.count } }
  y: { task: { script: x }, inputs: { n: w.count } }
  n: { task: { script: x }, inputs: { a: x.stdout, b: y.stdout } }
"#;

const ANY_SKIP: &str = r#"
nodes:
  src: { task: { script: x } }
  slow: { task: { script: x }, inputs: { v: src.stdout } }
  m: { any: { max_activations: 2 }, inputs: { a: src.stdout, b: slow.stdout } }
"#;

    fn sched(yaml: &str) -> Sched {
        let spec = parse_component(yaml).unwrap();
        Sched::build(&EmptyLibrary, &spec, &json!({})).unwrap()
    }

    fn stamp(pairs: &[(&str, u32)]) -> Stamp {
        pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    fn set(s: &mut Sched, node: &str, out: &str, v: Option<Value>, st: Stamp, seq: u64) {
        s.vals.insert((node.into(), out.into()), Val { v, stamp: st, seq });
    }

    #[test]
    fn any_drops_arrivals_from_older_rounds() {
        let mut s = sched(LOOP);
        { let w = s.nodes.get_mut("w").unwrap(); w.firings = 2; w.rounds_since_exempt = 2; }
        // Older round of `w`: dropped (consumed), no firing, no activation slot used.
        set(&mut s, "f", "stdout", Some(json!("old")), stamp(&[("w", 1)]), 5);
        assert!(matches!(s.plan("w", false, &HashSet::new()), Step::Consume { .. }));
        // The current round fires... unless the slots are used up (then it is the guard).
        set(&mut s, "f", "stdout", Some(json!("new")), stamp(&[("w", 2)]), 6);
        assert!(matches!(s.plan("w", false, &HashSet::new()), Step::Exhaust { .. }));
        { let w = s.nodes.get_mut("w").unwrap(); w.firings = 1; w.rounds_since_exempt = 1; }
        set(&mut s, "f", "stdout", Some(json!("new")), stamp(&[("w", 1)]), 7);
        assert!(matches!(s.plan("w", false, &HashSet::new()), Step::Fire { .. }));
        // Stale arrival with the slots used up must not trip the guard.
        { let w = s.nodes.get_mut("w").unwrap(); w.firings = 2; w.rounds_since_exempt = 2; }
        set(&mut s, "f", "stdout", Some(json!("old")), stamp(&[("w", 1)]), 8);
        assert!(matches!(s.plan("w", false, &HashSet::new()), Step::Consume { .. }));
    }

    #[test]
    fn firing_supersedes_older_in_flight_activations() {
        let mut s = sched(LOOP);
        let token = CancellationToken::new();
        {
            let f = s.nodes.get_mut("f").unwrap();
            f.running = true;
            f.run_stamp = stamp(&[("w", 1)]);
            f.run_exec = "f#1".into();
            f.run_cancel = Some(token.clone());
        }
        assert!(s.supersede("w", 1, |_| {}).is_empty(), "same round is not superseded");
        assert!(!token.is_cancelled());
        let victims = s.supersede("w", 2, |_| {});
        assert_eq!(victims.len(), 1);
        assert!(token.is_cancelled());
        assert!(s.nodes["f"].superseded);
        s.discard("f");
        assert!(!s.nodes["f"].running);
    }

    #[test]
    fn skipped_input_skips_even_while_another_is_missing() {
        let mut s = sched(JOIN2);
        set(&mut s, "x", "stdout", None, Stamp::new(), 3);
        // `y` has produced nothing yet.
        match s.plan("n", false, &HashSet::new()) {
            Step::Skip { reason, .. } => assert!(reason.contains("skipped output"), "{reason}"),
            _ => panic!("n should be skipped at once"),
        }
        // A skipped value from a round that is no longer current waits for the new round.
        s.nodes.get_mut("w").unwrap().firings = 2;
        set(&mut s, "x", "stdout", None, stamp(&[("w", 1)]), 4);
        assert!(matches!(s.plan("n", false, &HashSet::new()), Step::Idle));
        // From the current round: skipped immediately.
        set(&mut s, "x", "stdout", None, stamp(&[("w", 2)]), 5);
        assert!(matches!(s.plan("n", false, &HashSet::new()), Step::Skip { .. }));
        // The same skip is not recorded twice.
        let mut st = Stamp::new();
        st.insert("w".into(), 2);
        s.nodes.get_mut("n").unwrap().last_skip = Some(st);
        assert!(matches!(s.plan("n", false, &HashSet::new()), Step::Consume { .. }));
    }

    #[test]
    fn a_node_never_runs_ahead_of_an_upstream_about_to_act() {
        let mut s = sched(JOIN2);
        set(&mut s, "x", "stdout", Some(json!(1)), Stamp::new(), 3);
        set(&mut s, "y", "stdout", Some(json!(2)), Stamp::new(), 4);
        assert!(matches!(s.plan("n", false, &HashSet::new()), Step::Run { .. }));
        let pending: HashSet<String> = ["y".to_string()].into();
        assert!(matches!(s.plan("n", false, &pending), Step::Idle), "y is about to act in this round");
        s.nodes.get_mut("x").unwrap().running = true;
        assert!(matches!(s.plan("n", false, &HashSet::new()), Step::Idle));
    }

    #[test]
    fn any_is_skipped_only_when_nothing_can_arrive_any_more() {
        let mut s = sched(ANY_SKIP);
        set(&mut s, "src", "stdout", None, Stamp::new(), 2);
        // `slow` has not produced anything: an input may still deliver.
        assert!(!matches!(s.plan("m", false, &HashSet::new()), Step::SkipAny { .. }));
        set(&mut s, "slow", "stdout", None, Stamp::new(), 3);
        assert!(matches!(s.plan("m", false, &HashSet::new()), Step::SkipAny { .. }));
        // Skipped, yes, but never while something upstream runs or is about to act.
        s.nodes.get_mut("slow").unwrap().running = true;
        assert!(s.ancestors_busy("m", &HashSet::new()));
        s.nodes.get_mut("slow").unwrap().running = false;
        assert!(!s.ancestors_busy("m", &HashSet::new()));
        assert!(s.ancestors_busy("m", &["src".to_string()].into()));
    }

    #[test]
    fn canonical_order_ignores_declaration_order() {
        let a = sched(LOOP);
        let b = sched("nodes:\n  f: { task: { script: x }, inputs: { n: w.count } }\n  w: { any: { max_activations: 2 }, inputs: { a: f.stdout } }\n");
        assert_eq!(a.order, b.order);
        assert_eq!(a.order, vec!["w", "f"]);
    }

    fn inserted(effects: Vec<Effect>) -> Vec<Execution> {
        effects.into_iter().map(|Effect::InsertExec(e)| e).collect()
    }

    #[test]
    fn skip_records_a_skipped_execution_and_publishes_enabled_false() {
        let mut s = sched(JOIN2);
        let ex = inserted(s.skip("n", Some("why".into()), Stamp::new(), HashMap::new()));
        assert_eq!(ex.len(), 1);
        assert_eq!((ex[0].id.as_str(), ex[0].status, ex[0].skip_reason.as_deref()), ("n#1", ExecStatus::Skipped, Some("why")));
        assert_eq!(ex[0].outputs, json!({"enabled": false}));
        assert!(s.nodes["n"].out_skipped && s.nodes["n"].activations == 1);
        assert_eq!(s.vals[&("n".to_string(), "enabled".to_string())].v, Some(json!(false)));
    }

    #[test]
    fn firing_an_any_node_records_a_succeeded_execution_and_publishes_its_outputs() {
        let mut s = sched(LOOP);
        let step = Step::Fire { source: "a".into(), value: json!(7), stamp: Stamp::new(), consumed: HashMap::new() };
        let (error, effects) = s.fire("w", step);
        assert!(error.is_none());
        let ex = inserted(effects);
        assert_eq!(ex.len(), 1);
        assert_eq!(ex[0].status, ExecStatus::Succeeded);
        assert_eq!(ex[0].outputs, json!({"value": 7, "source": "a", "count": 1, "enabled": true}));
        assert_eq!(s.nodes["w"].firings, 1);
        assert_eq!(s.vals[&("w".to_string(), "count".to_string())].v, Some(json!(1)));
        // The round is part of the stamp of what it published.
        assert_eq!(s.vals[&("w".to_string(), "count".to_string())].stamp, stamp(&[("w", 1)]));
    }

    #[test]
    fn exhausting_an_any_node_fails_unless_its_exhausted_output_is_wired() {
        let mut s = sched(LOOP);
        let (error, effects) = s.fire("w", Step::Exhaust { stamp: Stamp::new(), consumed: HashMap::new() });
        let error = error.expect("the guard trips");
        assert!(error.starts_with("w#1: ") && error.contains("max_activations"), "{error}");
        let ex = inserted(effects);
        assert_eq!((ex.len(), ex[0].status), (1, ExecStatus::Failed));
        // Wired: a normal activation carrying exhausted = true.
        let mut s = sched(LOOP);
        s.nodes.get_mut("w").unwrap().exhausted_wired = true;
        let (error, effects) = s.fire("w", Step::Exhaust { stamp: Stamp::new(), consumed: HashMap::new() });
        assert!(error.is_none());
        let ex = inserted(effects);
        assert_eq!((ex.len(), ex[0].status), (1, ExecStatus::Succeeded));
        assert_eq!(ex[0].outputs, json!({"exhausted": true, "enabled": true}));
    }

    #[test]
    fn exempt_firings_start_a_fresh_budget() {
        let mut s = sched("nodes:
  w: { any: { max_activations: 2, exempt: [h], max_exempt: 1 }, inputs: { a: f.stdout, h: g.stdout } }
  f: { task: { script: x }, inputs: { n: w.count } }
  g: { task: { script: x }, inputs: { n: w.count } }
");
        let fire = |s: &mut Sched, source: &str| {
            let (err, _) = s.fire("w", Step::Fire { source: source.into(), value: json!(1), stamp: Stamp::new(), consumed: HashMap::new() });
            assert!(err.is_none());
        };
        fire(&mut s, "a");
        fire(&mut s, "a");
        assert_eq!((s.nodes["w"].firings, s.nodes["w"].rounds_since_exempt), (2, 2));
        // The agent budget is used up: a non-exempt arrival exhausts the node...
        set(&mut s, "f", "stdout", Some(json!("x")), stamp(&[("w", 2)]), 10);
        assert!(matches!(s.plan("w", false, &HashSet::new()), Step::Exhaust { .. }));
        // ...but an exempt one fires and resets it; `count` keeps going up.
        s.vals.remove(&("f".to_string(), "stdout".to_string()));
        set(&mut s, "g", "stdout", Some(json!("human")), stamp(&[("w", 2)]), 11);
        assert!(matches!(s.plan("w", false, &HashSet::new()), Step::Fire { ref source, .. } if source == "h"));
        fire(&mut s, "h");
        assert_eq!((s.nodes["w"].firings, s.nodes["w"].rounds_since_exempt, s.nodes["w"].exempt_firings), (3, 0, 1));
        assert_eq!(s.vals[&("w".to_string(), "count".to_string())].v, Some(json!(3)));
        assert!(s.can_fire_from("w", "a"));
        // `max_exempt` is used up: another exempt arrival exhausts.
        assert!(!s.can_fire_from("w", "h"));
        set(&mut s, "g", "stdout", Some(json!("again")), stamp(&[("w", 3)]), 12);
        assert!(matches!(s.plan("w", false, &HashSet::new()), Step::Exhaust { .. }));
        // Without `exempt` nothing changes: the budget is the firing count.
        let mut s = sched(LOOP);
        fire(&mut s, "a");
        assert_eq!(s.nodes["w"].rounds_since_exempt, s.nodes["w"].firings);
    }

    #[test]
    fn review_branch_outputs_are_skipped_unless_decided() {
        let mut s = sched("nodes:
  r: { human_review: {} }
  n: { task: { script: x }, inputs: { v: r.feedback } }
");
        s.nodes.get_mut("r").unwrap().running = true;
        s.complete("r", &Outcome::ok(json!({"approved": true, "decision": "approved", "comments": "", "review_id": "R1"})));
        let v = |s: &Sched, o: &str| s.vals[&("r".to_string(), o.to_string())].v.clone();
        assert_eq!(v(&s, "approved"), Some(json!(true)));
        assert_eq!(v(&s, "feedback"), None);
        assert_eq!(v(&s, "given_up"), None);
        assert_eq!(v(&s, "decision"), Some(json!("approved")));
        assert!(matches!(s.plan("n", false, &HashSet::new()), Step::Skip { .. }));
    }

    #[test]
    fn checkpoints_round_trip() {
        let mut s = sched("nodes:
  w: { any: { max_activations: 2, exempt: [h], max_exempt: 3 }, inputs: { a: f.stdout, h: r.feedback } }
  f: { task: { script: x }, inputs: { n: w.count } }
  r: { human_review: {}, inputs: { v: f.stdout } }
");
        let (_, _) = s.fire("w", Step::Fire { source: "h".into(), value: json!("fix"), stamp: Stamp::new(), consumed: HashMap::new() });
        let (_, _) = s.fire("w", Step::Fire { source: "a".into(), value: json!(1), stamp: Stamp::new(), consumed: HashMap::new() });
        set(&mut s, "f", "stdout", Some(json!("out")), stamp(&[("w", 2)]), 9);
        set(&mut s, "r", "approved", None, stamp(&[("w", 2)]), 10);
        let (exec, _, _) = s.begin("r", stamp(&[("w", 2)]), HashMap::from([("v".to_string(), 9)]), CancellationToken::new());
        let cp = s.checkpoint();
        assert_eq!((cp.nodes["w"].exempt_firings, cp.nodes["w"].rounds_since_exempt, cp.nodes["w"].firings), (1, 1, 2));
        assert!(cp.nodes["r"].running && cp.nodes["r"].run_exec == exec);
        // Through JSON, into a fresh scheduler, and out again: the same state.
        let cp: Checkpoint = serde_json::from_value(serde_json::to_value(&cp).unwrap()).unwrap();
        let mut again = sched("nodes:
  w: { any: { max_activations: 2, exempt: [h], max_exempt: 3 }, inputs: { a: f.stdout, h: r.feedback } }
  f: { task: { script: x }, inputs: { n: w.count } }
  r: { human_review: {}, inputs: { v: f.stdout } }
");
        again.restore(&cp).unwrap();
        let mut cp2 = again.checkpoint();
        cp2.at = cp.at;
        assert_eq!(cp2, cp);
        assert_eq!(again.vals[&("r".to_string(), "approved".to_string())].v, None, "a skipped value stays skipped");
        // A checkpoint of another graph is refused.
        let mut other = sched(LOOP);
        assert!(other.restore(&cp).is_err());
    }

    #[test]
    fn nodes_whose_inputs_never_arrive_are_skipped_once() {
        let mut s = sched("nodes:
  a: { task: { script: x } }
  b: { task: { script: x }, inputs: { v: a.stdout } }
");
        let ex = inserted(s.resolve_unarrived());
        assert_eq!(ex.len(), 1);
        assert_eq!((ex[0].node_id.as_str(), ex[0].status, ex[0].skip_reason.as_deref()), ("b", ExecStatus::Skipped, Some("inputs never arrived")));
        assert!(s.resolve_unarrived().is_empty(), "a node that was handled is not skipped again");
    }
}
