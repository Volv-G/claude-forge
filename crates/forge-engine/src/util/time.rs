//! Time zone helpers shared by triggers (schedules) and the runtime (usage-limit reset times).

use chrono_tz::Tz;
use std::sync::OnceLock;

/// The server's local IANA zone (UTC when it can't be determined).
pub fn local_tz() -> Tz {
    static TZ: OnceLock<Tz> = OnceLock::new();
    *TZ.get_or_init(|| iana_time_zone::get_timezone().ok().and_then(|n| n.parse().ok()).unwrap_or(Tz::UTC))
}
