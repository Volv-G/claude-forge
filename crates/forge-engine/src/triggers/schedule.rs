//! Schedules: `every` intervals and cron expressions with their time zones.

use super::*;

/// A parsed schedule.
#[derive(Debug)]
pub enum Cadence {
    Cron(Box<Cron>),
    Every(chrono::Duration),
}

/// `30s`, `15m`, `2h`, `1d` -> seconds (at least [`MIN_EVERY_SECS`]).
pub fn parse_every(s: &str) -> Result<u64, String> {
    let s = s.trim();
    let bad = || format!("invalid `every` value `{s}`: use a number and a unit like `30s`, `15m`, `2h` or `1d`");
    let unit = s.chars().last().ok_or_else(bad)?;
    let mult = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        'd' => 86400,
        _ => return Err(bad()),
    };
    let n: u64 = s[..s.len() - 1].parse().map_err(|_| bad())?;
    let secs = n.checked_mul(mult).ok_or_else(bad)?;
    if secs < MIN_EVERY_SECS {
        return Err(format!("`every` must be at least {MIN_EVERY_SECS}s (got `{s}`)"));
    }
    if secs > 366 * 86400 {
        return Err(format!("`every` is too long (`{s}`); the maximum is 366d"));
    }
    Ok(secs)
}

pub fn parse_cron(expr: &str) -> Result<Cron, String> {
    let fields = expr.split_whitespace().count();
    if fields != 5 {
        return Err(format!("invalid cron `{expr}`: expected 5 fields (minute hour day-of-month month day-of-week), got {fields}"));
    }
    CronParser::builder()
        .seconds(Seconds::Disallowed)
        .build()
        .parse(expr)
        .map_err(|e| format!("invalid cron `{expr}`: {e}"))
}

/// The server's local IANA zone (UTC when it can't be determined).
pub fn local_tz() -> Tz {
    static TZ: OnceLock<Tz> = OnceLock::new();
    *TZ.get_or_init(|| iana_time_zone::get_timezone().ok().and_then(|n| n.parse().ok()).unwrap_or(Tz::UTC))
}

pub fn parse_tz(name: Option<&str>) -> Result<Tz, String> {
    match name.map(str::trim).filter(|n| !n.is_empty()) {
        None => Ok(local_tz()),
        Some(n) => n.parse().map_err(|_| format!("unknown timezone `{n}` (use an IANA name like `Europe/Berlin`)")),
    }
}

/// A schedule's cadence and zone.
#[derive(Debug)]
pub struct Schedule {
    pub cadence: Cadence,
    pub tz: Tz,
}

impl Schedule {
    pub fn new(cron: Option<&str>, every: Option<&str>, timezone: Option<&str>) -> Result<Schedule, String> {
        let tz = parse_tz(timezone)?;
        let cadence = match (cron.map(str::trim).filter(|c| !c.is_empty()), every.map(str::trim).filter(|c| !c.is_empty())) {
            (Some(c), None) => Cadence::Cron(Box::new(parse_cron(c)?)),
            (None, Some(e)) => Cadence::Every(chrono::Duration::seconds(parse_every(e)? as i64)),
            (Some(_), Some(_)) => return Err("a schedule takes `cron` or `every`, not both".into()),
            (None, None) => return Err("a schedule needs `cron` (5 fields) or `every` (like `15m`)".into()),
        };
        Ok(Schedule { cadence, tz })
    }

    /// The first fire time strictly after `after`.
    pub fn next_after(&self, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match &self.cadence {
            Cadence::Every(d) => Some(after + *d),
            Cadence::Cron(c) => c.find_next_occurrence(&after.with_timezone(&self.tz), false).ok().map(|t| t.with_timezone(&Utc)),
        }
    }

    /// How many fire times fall in `(from, to]` (counting at most `cap`).
    pub fn count_between(&self, from: DateTime<Utc>, to: DateTime<Utc>, cap: u32) -> u32 {
        if to <= from {
            return 0;
        }
        match &self.cadence {
            Cadence::Every(d) => (((to - from).num_seconds() / d.num_seconds().max(1)).max(0) as u32).min(cap),
            Cadence::Cron(_) => {
                let (mut n, mut at) = (0, from);
                while n < cap {
                    match self.next_after(at) {
                        Some(t) if t <= to => {
                            n += 1;
                            at = t;
                        }
                        _ => break,
                    }
                }
                n
            }
        }
    }
}

impl Trigger {
    pub fn schedule(&self) -> Option<Result<Schedule, String>> {
        match &self.source {
            Source::Schedule { cron, every, timezone } => Some(Schedule::new(cron.as_deref(), every.as_deref(), timezone.as_deref())),
            _ => None,
        }
    }
}
