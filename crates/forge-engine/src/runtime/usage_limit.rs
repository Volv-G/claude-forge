//! Recognising Claude usage-limit messages and their reset times (docs/design/usage-limits.md, section 4.3).
//!
//! Recognition is anchored: a text counts only when it is short and starts with one of the known
//! lead-ins, so an agent writing *about* limits mid-paragraph is never taken for one.

use crate::types::usage_limit::{LimitScope, UsageLimit};
use chrono::{DateTime, Datelike, Duration, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc, Weekday};
use chrono_tz::Tz;
use regex::Regex;
use std::str::FromStr;
use std::sync::OnceLock;

/// Longest text (after trimming) that can be a limit message.
const MAX_TEXT_CHARS: usize = 400;
/// The stored message is trimmed to this many chars.
const MAX_MESSAGE_CHARS: usize = 500;
/// A reset this far in the past still counts (clock skew, the minute the CLI rounds to).
const PAST_SLACK_MINUTES: i64 = 5;
/// A reset further ahead than this is not believed.
const MAX_AHEAD_DAYS: i64 = 8;

const SCOPE: &str = r"5-hour|five-hour|session|opus weekly|weekly opus|sonnet weekly|weekly sonnet|weekly|opus|sonnet|usage";

fn lead_in() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(&format!(
            r"(?s)^(?:(?:api )?error:\s*)?(?:you(?:'ve| have) (?:hit|reached) your (?:(?P<s1>{SCOPE})\s+)?limit|(?:claude(?: ai)?\s+)?(?P<s2>{SCOPE})\s+limit reached)\b(?P<rest>.*)$"
        ))
        .unwrap()
    })
}

fn reset_clause() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)(?:\|\s*(?P<unix>\d{9,14})\b|\b(?:will reset at|resets at|reset at|resets)\s+(?P<clause>.+))").unwrap())
}

fn scope_of(words: Option<&str>) -> LimitScope {
    match words {
        Some("5-hour" | "five-hour" | "session") => LimitScope::FiveHour,
        Some("weekly") => LimitScope::Weekly,
        Some("opus" | "opus weekly" | "weekly opus") => LimitScope::WeeklyOpus,
        Some("sonnet" | "sonnet weekly" | "weekly sonnet") => LimitScope::WeeklySonnet,
        _ => LimitScope::Other,
    }
}

fn trim_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// A plausible reset: not more than a few minutes in the past, not more than 8 days ahead.
pub fn sane_reset(at: DateTime<Utc>, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    (at >= now - Duration::minutes(PAST_SLACK_MINUTES) && at <= now + Duration::days(MAX_AHEAD_DAYS)).then_some(at)
}

/// Unix seconds (or milliseconds, for values above 10^12) as an instant.
pub fn from_unix(n: i64) -> Option<DateTime<Utc>> {
    if n > 1_000_000_000_000 {
        DateTime::from_timestamp_millis(n)
    } else {
        DateTime::from_timestamp(n, 0)
    }
}

/// Is this text a usage-limit message? Returns the parsed limit.
pub fn parse_limit_text(text: &str, now: DateTime<Utc>, local: Tz) -> Option<UsageLimit> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_TEXT_CHARS {
        return None;
    }
    // Lowercased with typographic apostrophes made plain; the original keeps the zone's case.
    let lower = trimmed.replace('\u{2019}', "'").to_lowercase();
    let caps = lead_in().captures(&lower)?;
    let scope = scope_of(caps.name("s1").or(caps.name("s2")).map(|m| m.as_str()));
    let rest_start = caps.name("rest").map(|m| m.start()).unwrap_or(lower.len());
    let mut limit = UsageLimit { scope, resets_at: None, tz: None, message: trim_chars(trimmed, MAX_MESSAGE_CHARS) };
    // The same position in the original (lowercasing and the apostrophe swap keep ASCII lengths;
    // fall back to the lowercased text if they don't line up).
    let original = trimmed.replace('\u{2019}', "'");
    let rest = if original.len() == lower.len() { &original[rest_start..] } else { &lower[rest_start..] };
    if let Some(c) = reset_clause().captures(rest) {
        if let Some(unix) = c.name("unix").and_then(|m| m.as_str().parse::<i64>().ok()) {
            limit.resets_at = from_unix(unix).and_then(|t| sane_reset(t, now));
        } else if let Some(clause) = c.name("clause") {
            if let Some((at, tz)) = parse_reset(clause_text(clause.as_str()), now, local) {
                limit.resets_at = Some(at);
                limit.tz = tz;
            }
        }
    }
    Some(limit)
}

fn zone_suffix() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\(\s*(?P<tz>[A-Za-z][A-Za-z0-9_+\-]*(?:/[A-Za-z0-9_+\-]+)*)\s*\)\s*$").unwrap())
}

fn time_suffix() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?:^|\s)(?P<h>\d{1,2})(?::(?P<m>\d{2}))?\s*(?P<ap>am|pm)?$").unwrap())
}

/// The reset clause alone: up to the zone's closing parenthesis, a separator or the end of the sentence.
fn clause_text(s: &str) -> &str {
    let s = match s.find(')') {
        Some(i) => &s[..=i],
        None => s,
    };
    let s = &s[..s.find(['\n', '\u{b7}', '\u{2022}', '\u{2219}', '|']).unwrap_or(s.len())];
    match s.find(". ") {
        Some(i) => &s[..i],
        None => s,
    }
}

fn month_of(s: &str) -> Option<u32> {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let s = s.trim_end_matches('.');
    if s.len() < 3 {
        return None;
    }
    let i = MONTHS.iter().position(|m| s.starts_with(m))?;
    // Either the abbreviation or a prefix of the full name ("sept" is accepted too).
    Some(i as u32 + 1)
}

fn weekday_of(s: &str) -> Option<Weekday> {
    let s = s.trim_end_matches('.');
    if s.len() < 3 {
        return None;
    }
    [
        ("mon", Weekday::Mon),
        ("tue", Weekday::Tue),
        ("wed", Weekday::Wed),
        ("thu", Weekday::Thu),
        ("fri", Weekday::Fri),
        ("sat", Weekday::Sat),
        ("sun", Weekday::Sun),
    ]
    .iter()
    .find(|(p, _)| s.starts_with(p))
    .map(|(_, d)| *d)
}

/// A local date and time in `tz` as an instant: a time in a DST gap moves forward an hour, an
/// ambiguous one takes the earlier instant.
fn localize(tz: Tz, ndt: NaiveDateTime) -> Option<DateTime<Utc>> {
    match tz.from_local_datetime(&ndt) {
        LocalResult::Single(t) => Some(t.with_timezone(&Utc)),
        LocalResult::Ambiguous(a, _) => Some(a.with_timezone(&Utc)),
        LocalResult::None => match tz.from_local_datetime(&(ndt + Duration::hours(1))) {
            LocalResult::Single(t) => Some(t.with_timezone(&Utc)),
            LocalResult::Ambiguous(a, _) => Some(a.with_timezone(&Utc)),
            LocalResult::None => None,
        },
    }
}

/// What precedes the time of a reset clause.
enum DatePart {
    None,
    MonthDay(u32, u32),
    Weekday(Weekday),
}

fn date_part(s: &str) -> Option<DatePart> {
    let words: Vec<&str> = s.split_whitespace().filter(|w| *w != "on").collect();
    let day = |w: &str| -> Option<u32> {
        let d: String = w.chars().take_while(|c| c.is_ascii_digit()).collect();
        let tail = &w[d.len()..];
        if !(tail.is_empty() || ["st", "nd", "rd", "th"].contains(&tail)) {
            return None;
        }
        d.parse().ok().filter(|d| (1..=31).contains(d))
    };
    match words.as_slice() {
        [] => Some(DatePart::None),
        [w] => weekday_of(w).map(DatePart::Weekday),
        [a, b] => match (month_of(a), day(b), day(a), month_of(b)) {
            (Some(m), Some(d), _, _) => Some(DatePart::MonthDay(m, d)),
            (_, _, Some(d), Some(m)) => Some(DatePart::MonthDay(m, d)),
            _ => None,
        },
        // "monday dec 9"
        [w, a, b] if weekday_of(w).is_some() => match (month_of(a), day(b), day(a), month_of(b)) {
            (Some(m), Some(d), _, _) => Some(DatePart::MonthDay(m, d)),
            (_, _, Some(d), Some(m)) => Some(DatePart::MonthDay(m, d)),
            _ => None,
        },
        _ => None,
    }
}

/// The reset clause ("1pm (America/Los_Angeles)", "Dec 9, 10am (Europe/Berlin)", "13:00") as an
/// instant after `now`, with the zone the clause named. `None` when it doesn't parse or the
/// instant is not plausible (more than 5 min past, more than 8 days ahead).
pub fn parse_reset(clause: &str, now: DateTime<Utc>, local: Tz) -> Option<(DateTime<Utc>, Option<String>)> {
    let mut s = clause.trim().trim_end_matches(['.', '!']).trim().to_string();
    let mut named: Option<String> = None;
    let mut tz = local;
    if let Some(c) = zone_suffix().captures(&s) {
        let name = c.name("tz").unwrap().as_str().to_string();
        let zone = Tz::from_str(&name).ok()?;
        tz = zone;
        named = Some(zone.name().to_string());
        let start = c.get(0).unwrap().start();
        s.truncate(start);
    }
    let s = s.to_lowercase().replace(',', " ").replace(" at ", " ");
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = time_suffix().captures(&s)?;
    let mut hour: u32 = t.name("h")?.as_str().parse().ok()?;
    let minute: u32 = t.name("m").map(|m| m.as_str().parse().ok()).unwrap_or(Some(0))?;
    let ap = t.name("ap").map(|m| m.as_str().starts_with('p'));
    if ap.is_none() && t.name("m").is_none() {
        return None; // a bare number is no time
    }
    match ap {
        Some(pm) => {
            if !(1..=12).contains(&hour) {
                return None;
            }
            hour = match (hour, pm) {
                (12, false) => 0,
                (12, true) => 12,
                (h, true) => h + 12,
                (h, false) => h,
            };
        }
        None if hour > 23 => return None,
        None => {}
    }
    let time = NaiveTime::from_hms_opt(hour, minute, 0)?;
    let before = s[..t.get(0)?.start()].trim();
    let earliest = now - Duration::minutes(PAST_SLACK_MINUTES);
    let today = now.with_timezone(&tz).date_naive();
    let at = match date_part(before)? {
        DatePart::None => {
            let at = localize(tz, today.and_time(time))?;
            if at < earliest { localize(tz, (today + Duration::days(1)).and_time(time))? } else { at }
        }
        DatePart::MonthDay(m, d) => {
            let year = today.year();
            let at = NaiveDate::from_ymd_opt(year, m, d).and_then(|date| localize(tz, date.and_time(time)));
            match at {
                Some(at) if at >= earliest => at,
                _ => localize(tz, NaiveDate::from_ymd_opt(year + 1, m, d)?.and_time(time))?,
            }
        }
        DatePart::Weekday(wd) => {
            let ahead = (wd.num_days_from_monday() + 7 - today.weekday().num_days_from_monday()) % 7;
            let date = today + Duration::days(ahead as i64);
            let at = localize(tz, date.and_time(time))?;
            if at < earliest { localize(tz, (date + Duration::days(7)).and_time(time))? } else { at }
        }
    };
    Some((sane_reset(at, now)?, named))
}

#[cfg(test)]
mod tests;
