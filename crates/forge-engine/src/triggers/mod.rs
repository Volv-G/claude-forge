//! Triggers: schedules, webhooks and event reactions that start runs or message
//! agents. Built on the event bus (`events.rs`) and `ChatManager`
//! (`deliver`, `start_worker_run`). See docs/triggers.md.

use crate::chat::ChatManager;
use crate::engine::Engine;
use crate::events::{valid_event_type, Actor, DeliveryOutcome, EventSource, EventSourceKind, ForgeEvent, Target, TriggerCause};
use crate::runtime::AgentMessage;
use crate::StartRunRequest;
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use croner::parser::{CronParser, Seconds};
use croner::Cron;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::Sha256;
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

mod firing;
mod loops;
mod matching;
mod model;
mod schedule;
mod store;
mod template;
mod webhook_auth;

pub use model::{Overlap, Caps, Filter, Source, TriggerTarget, Outcome, OutcomeStatus, Trigger, HistoryEntry, TriggerError};
pub use schedule::{Cadence, parse_every, parse_cron, local_tz, parse_tz, Schedule};
pub use template::{validate_template, render_value, render_string, render_json};
pub use matching::{event_matches};
pub use webhook_auth::{ct_eq, github_signature_valid, Presented, verify_webhook};
pub use firing::{FireInput, WebhookRequest, WebhookResult};

use model::*;
use template::*;
use webhook_auth::*;

/// A chain of trigger-caused events stops at this depth.
pub const MAX_DEPTH: u32 = 5;
/// Shortest `every` interval.
pub const MIN_EVERY_SECS: u64 = 30;
/// Webhook body limit.
pub const MAX_WEBHOOK_BODY: usize = 1024 * 1024;
/// Authenticated webhook calls per trigger per minute.
pub const WEBHOOK_RATE_PER_MIN: usize = 60;
/// Failed authentications per trigger per minute (beyond: 429).
pub const WEBHOOK_FAIL_PER_MIN: usize = 30;
/// Minimum length (bytes) of a webhook secret.
pub const SECRET_BYTES: usize = 32;
const HISTORY_KEEP_LINES: usize = 1000;
const HISTORY_ROTATE_BYTES: u64 = 2 * 1024 * 1024;
/// Placeholder in the running list while a firing starts its run.
const RESERVED: &str = "<starting>";
const PRIME_CTX_TTL: Duration = Duration::from_secs(15 * 60);
const MASK_PREFIX: &str = "…";

type Key = (String, String);

/// What identifies a version of a file on disk: modification time and length.
type FileStamp = (std::time::SystemTime, u64);

/// The firings of one trigger on one day: how many, and their runs (for the cost cap).
struct DayCount {
    day: chrono::NaiveDate,
    firings: u32,
    run_ids: Vec<String>,
}

pub struct Triggers {
    engine: Engine,
    chat: Arc<ChatManager>,
    /// Serializes read-modify-write of a project's triggers.json (one lock per project).
    io: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// The parsed triggers.json of each project and the file stamp they were read at.
    cache: Mutex<HashMap<String, (FileStamp, Vec<Trigger>)>>,
    /// Today's firings per trigger (see `cap_reached`).
    today: Mutex<HashMap<Key, DayCount>>,
    notify: Notify,
    /// Runs started by a trigger that haven't ended.
    running: Mutex<HashMap<Key, Vec<String>>>,
    /// At most one held firing per trigger (overlap `queue`).
    pending: Mutex<HashMap<Key, FireInput>>,
    /// Scheduler cursors (last time a schedule was served).
    cursors: Mutex<HashMap<Key, DateTime<Utc>>>,
    rate: Mutex<HashMap<(String, String, bool), VecDeque<Instant>>>,
    prime_ctx: Mutex<HashMap<String, (TriggerCause, Instant)>>,
}

impl Triggers {
    pub fn new(engine: Engine, chat: Arc<ChatManager>) -> Arc<Self> {
        Arc::new(Triggers {
            engine,
            chat,
            io: Mutex::new(HashMap::new()),
            cache: Mutex::new(HashMap::new()),
            today: Mutex::new(HashMap::new()),
            notify: Notify::new(),
            running: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            cursors: Mutex::new(HashMap::new()),
            rate: Mutex::new(HashMap::new()),
            prime_ctx: Mutex::new(HashMap::new()),
        })
    }

    /// Create the trigger system and start the scheduler and the event watcher.
    /// Needs a Tokio runtime.
    pub fn start(engine: Engine, chat: Arc<ChatManager>) -> Arc<Self> {
        let t = Self::new(engine, chat);
        t.spawn_loops();
        t
    }

    /// Start the scheduler and the event watcher of a trigger system made with `new`.
    /// Needs a Tokio runtime.
    pub fn spawn_loops(self: &Arc<Self>) {
        tokio::spawn(self.clone().scheduler_loop());
        // Subscribe before spawning: events published right after `start` must not be missed.
        let rx = self.engine.events().subscribe();
        tokio::spawn(self.clone().event_loop(rx));
    }
}

#[cfg(test)]
mod tests;
