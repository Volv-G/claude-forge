//! Small text helpers for notices, chat lines and log messages.

/// `s` cut to at most `max` bytes (on a character boundary), with `…` appended when cut.
pub fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

/// The first non-blank line of `s`, trimmed, cut like [`truncate`].
pub fn first_line(s: &str, max: usize) -> String {
    truncate(s.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim(), max)
}

/// `s` trimmed and cut to at most `max` characters, with `…` appended when cut.
pub fn clip(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_string();
    }
    format!("{}…", s.chars().take(max).collect::<String>())
}

/// `5s`, `2m05s`, `1h01m`.
pub fn fmt_duration(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(truncate("héllo", 2), "h…");
        assert_eq!(first_line("\n  hello\nworld", 100), "hello");
        assert_eq!(clip("  héllo  ", 3), "hél…");
        assert_eq!(fmt_duration(7300), "2h01m");
    }
}
