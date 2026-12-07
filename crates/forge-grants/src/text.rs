//! Sanitising text that comes from untrusted sources (an agent's reason, labels, names) before it is stored or shown.

/// Longest reason kept, in characters.
pub const REASON_MAX: usize = 200;
/// Longest label (requester parts, project, role, worker), in characters.
pub const LABEL_MAX: usize = 100;
/// Longest path, in characters.
pub const PATH_MAX: usize = 1024;

/// Bidirectional overrides and invisible format characters that can make shown text differ from the real text
/// (U+200B–U+200F, U+202A–U+202E, U+2066–U+2069, U+FEFF), plus U+061C and U+2060–U+2064.
pub fn is_format_char(c: char) -> bool {
    matches!(c as u32, 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2069 | 0xFEFF | 0x061C)
}

/// Control characters (C0, DEL, C1).
pub fn is_control_char(c: char) -> bool {
    (c as u32) < 0x20 || (0x7F..=0x9F).contains(&(c as u32))
}

/// One line of plain text: control characters become spaces, format characters are dropped, runs of whitespace are
/// collapsed, the result is trimmed and capped at `max` characters (an ellipsis marks a cut).
pub fn one_line(s: &str, max: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max * 4));
    let mut space = false;
    for c in s.chars() {
        if is_format_char(c) {
            continue;
        }
        let c = if is_control_char(c) || c.is_whitespace() {
            ' '
        } else {
            c
        };
        if c == ' ' {
            if !space && !out.is_empty() {
                out.push(' ');
            }
            space = true;
        } else {
            out.push(c);
            space = false;
        }
    }
    let trimmed = out.trim_end();
    if trimmed.chars().count() <= max {
        return trimmed.to_string();
    }
    let mut cut: String = trimmed.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// A reason as stored and shown: one line, at most [`REASON_MAX`] characters.
pub fn reason(s: &str) -> String {
    one_line(s, REASON_MAX)
}

/// A label as stored and shown: one line, at most [`LABEL_MAX`] characters.
pub fn label(s: &str) -> String {
    one_line(s, LABEL_MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_controls_and_bidi_and_caps() {
        assert_eq!(one_line("  a\tb\r\n\u{202E}c\u{200B}d  ", 50), "a b cd");
        assert_eq!(one_line("abcdef", 4), "abc…");
        assert_eq!(one_line("abcd", 4), "abcd");
        assert_eq!(reason(&"x".repeat(300)).chars().count(), REASON_MAX);
        assert_eq!(label("\u{1b}[31mred"), "[31mred");
    }
}
