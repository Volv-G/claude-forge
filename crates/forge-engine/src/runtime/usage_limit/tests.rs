use super::*;

fn utc(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

/// Sunday 2026-12-06 18:00 UTC = 10:00 in Los Angeles, 19:00 in Berlin.
fn now() -> DateTime<Utc> {
    utc("2026-12-06T18:00:00Z")
}

const BERLIN: Tz = chrono_tz::Europe::Berlin;

#[test]
fn known_messages_are_recognised_with_scope_and_reset() {
    // (text, scope, reset, zone)
    let cases: &[(&str, LimitScope, Option<&str>, Option<&str>)] = &[
        // Seen in production (Prime turn: "turn ended: success · 1 steps · $0").
        ("You've hit your 5-hour limit \u{b7} resets 1pm (America/Los_Angeles)", LimitScope::FiveHour, Some("2026-12-06T21:00:00Z"), Some("America/Los_Angeles")),
        ("You\u{2019}ve hit your 5-hour limit \u{b7} resets 1pm (America/Los_Angeles)", LimitScope::FiveHour, Some("2026-12-06T21:00:00Z"), Some("America/Los_Angeles")),
        ("You've hit your limit \u{b7} resets 3pm (Europe/Berlin)", LimitScope::Other, Some("2026-12-07T14:00:00Z"), Some("Europe/Berlin")),
        ("You have reached your weekly limit \u{b7} resets Dec 9, 10am (Europe/Berlin)", LimitScope::Weekly, Some("2026-12-09T09:00:00Z"), Some("Europe/Berlin")),
        ("You've hit your Opus weekly limit \u{b7} resets Dec 9 at 10am (Europe/Berlin)", LimitScope::WeeklyOpus, Some("2026-12-09T09:00:00Z"), Some("Europe/Berlin")),
        ("You've hit your Sonnet limit \u{b7} resets 9 Dec 10:00 (Europe/Berlin)", LimitScope::WeeklySonnet, Some("2026-12-09T09:00:00Z"), Some("Europe/Berlin")),
        ("5-hour limit reached \u{2219} resets 1:30 pm (Europe/Berlin)", LimitScope::FiveHour, Some("2026-12-07T12:30:00Z"), Some("Europe/Berlin")),
        ("Opus weekly limit reached \u{2219} resets Monday 9am (Europe/Berlin)", LimitScope::WeeklyOpus, Some("2026-12-07T08:00:00Z"), Some("Europe/Berlin")),
        ("Session limit reached \u{b7} resets 13:00 (UTC)", LimitScope::FiveHour, Some("2026-12-07T13:00:00Z"), Some("UTC")),
        // Without a zone: Forge's local zone (Berlin in this test).
        ("You've hit your 5-hour limit. It resets 20:00", LimitScope::FiveHour, Some("2026-12-06T19:00:00Z"), None),
        ("Claude usage limit reached. Your limit will reset at 9pm (America/New_York).", LimitScope::Other, Some("2026-12-07T02:00:00Z"), Some("America/New_York")),
        // The older format: unix seconds (and milliseconds).
        ("Claude AI usage limit reached|1765054800", LimitScope::Other, None, None),
        ("Claude AI usage limit reached|1796602800", LimitScope::Other, Some("2026-12-07T00:20:00Z"), None),
        ("Claude AI usage limit reached|1796602800000", LimitScope::Other, Some("2026-12-07T00:20:00Z"), None),
        ("API Error: Claude AI usage limit reached|1796602800", LimitScope::Other, Some("2026-12-07T00:20:00Z"), None),
        // Recognised, but the reset can't be read: the hold uses its backoff.
        ("Usage limit reached", LimitScope::Other, None, None),
        ("You've hit your 5-hour limit \u{b7} resets soon", LimitScope::FiveHour, None, None),
        ("You've hit your 5-hour limit \u{b7} resets 1pm (Mars/Olympus_Mons)", LimitScope::FiveHour, None, None),
    ];
    for (text, scope, reset, tz) in cases {
        let l = parse_limit_text(text, now(), BERLIN).unwrap_or_else(|| panic!("not recognised: {text}"));
        assert_eq!(l.scope, *scope, "{text}");
        assert_eq!(l.resets_at, reset.map(utc), "{text}");
        assert_eq!(l.tz.as_deref(), *tz, "{text}");
        assert_eq!(l.message, text.trim(), "{text}");
    }
}

#[test]
fn ordinary_text_is_not_a_limit() {
    for text in [
        "I've hit the 5-hour limit before, so I split the work into two runs.",
        "The tests pass. Note: you've hit your 5-hour limit only if the banner shows it.",
        "API Error: 429 {\"type\":\"error\",\"error\":{\"type\":\"rate_limit_error\",\"message\":\"Number of requests has exceeded your per-minute rate limit\"}}",
        "Prompt is too long",
        "Limit reached for retries; giving up.",
        "",
    ] {
        assert!(parse_limit_text(text, now(), BERLIN).is_none(), "{text}");
    }
    // A long text that starts with the phrase is an agent's answer, not the CLI's message.
    let long = format!("You've hit your 5-hour limit \u{b7} resets 1pm (America/Los_Angeles). {}", "More details. ".repeat(40));
    assert!(parse_limit_text(&long, now(), BERLIN).is_none());
}

#[test]
fn a_time_already_past_today_means_tomorrow() {
    // 10:00 in LA: 9am is past -> tomorrow; 9:58 is within the 5-minute slack -> today.
    let (at, _) = parse_reset("9am (America/Los_Angeles)", now(), BERLIN).unwrap();
    assert_eq!(at, utc("2026-12-07T17:00:00Z"));
    let (at, _) = parse_reset("9:58 (America/Los_Angeles)", now(), BERLIN).unwrap();
    assert_eq!(at, utc("2026-12-06T17:58:00Z"));
    assert_eq!(parse_reset("12am (UTC)", now(), BERLIN).unwrap().0, utc("2026-12-07T00:00:00Z"));
    assert_eq!(parse_reset("12pm (UTC)", now(), BERLIN).unwrap().0, utc("2026-12-07T12:00:00Z"));
}

#[test]
fn dates_roll_over_into_the_next_year_and_implausible_ones_are_dropped() {
    let dec30 = utc("2026-12-30T12:00:00Z");
    assert_eq!(parse_reset("Jan 2, 10am (UTC)", dec30, BERLIN).unwrap().0, utc("2027-01-02T10:00:00Z"));
    // More than 8 days ahead is not believed.
    assert!(parse_reset("Dec 20, 10am (UTC)", now(), BERLIN).is_none());
    // Not a time at all.
    assert!(parse_reset("Dec 9", now(), BERLIN).is_none());
    assert!(parse_reset("25:00", now(), BERLIN).is_none());
    assert!(parse_reset("13pm", now(), BERLIN).is_none());
}

#[test]
fn dst_edges_in_los_angeles() {
    let la = chrono_tz::America::Los_Angeles;
    // 2027-03-14: 2:30 does not exist (spring forward) -> 3:30 PDT.
    let before = utc("2027-03-13T20:00:00Z");
    assert_eq!(parse_reset("Mar 14, 2:30am", before, la).unwrap().0, utc("2027-03-14T10:30:00Z"));
    // 2026-11-01: 1:30 happens twice (fall back) -> the earlier, PDT.
    let before = utc("2026-10-31T20:00:00Z");
    assert_eq!(parse_reset("Nov 1, 1:30am", before, la).unwrap().0, utc("2026-11-01T08:30:00Z"));
}

#[test]
fn weekdays_name_the_next_such_day() {
    // Sunday 2026-12-06: "Sunday 11pm" is still ahead today, "Sun 9am" (Berlin) is next week.
    assert_eq!(parse_reset("Sunday 11pm (Europe/Berlin)", now(), BERLIN).unwrap().0, utc("2026-12-06T22:00:00Z"));
    assert_eq!(parse_reset("Sun 9am (Europe/Berlin)", now(), BERLIN).unwrap().0, utc("2026-12-13T08:00:00Z"));
}
