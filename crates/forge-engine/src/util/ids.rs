//! Ids and file names made from user text.

/// A name usable as an id or file name: `[a-z0-9-]` (and `_` when `underscore`), 1..=`max`
/// bytes, starting alphanumeric.
pub fn valid_slug(s: &str, max: usize, underscore: bool) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || (underscore && c == '_'))
}

/// Lowercase alphanumerics separated by single `-`, at most `max` characters; `fallback` if
/// nothing is left. The cut at `max` may leave a trailing `-` (callers that mind trim it).
pub fn slugify(name: &str, max: usize, fallback: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').chars().take(max).collect::<String>();
    if out.is_empty() {
        fallback.into()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_follow_each_callers_limits() {
        // projects: 64 bytes, `_` allowed
        assert!(valid_slug("my_project-1", 64, true));
        assert!(!valid_slug("my_project", 64, false), "triggers don't allow `_`");
        assert!(!valid_slug("", 64, true));
        assert!(!valid_slug("-x", 64, true));
        assert!(!valid_slug("Upper", 64, true));
        assert!(valid_slug(&"a".repeat(64), 64, true) && !valid_slug(&"a".repeat(65), 64, true));
        // triggers: 40 bytes
        assert!(valid_slug(&"a".repeat(40), 40, false) && !valid_slug(&"a".repeat(41), 40, false));
    }

    #[test]
    fn slugify_cases_of_projects_and_triggers() {
        assert_eq!(slugify("  My Demo App! ", 48, "project"), "my-demo-app");
        assert_eq!(slugify("***", 48, "project"), "project");
        assert_eq!(slugify("", 36, "trigger"), "trigger");
        assert_eq!(slugify("a  b--c", 36, "trigger"), "a-b-c");
        assert_eq!(slugify("Ünï x", 36, "trigger"), "n-x");
        // the cut can leave a trailing dash (the trigger caller trims it)
        assert_eq!(slugify("aaaa bbbb", 5, "x"), "aaaa-");
        assert_eq!(slugify(&"x".repeat(60), 48, "project").len(), 48);
    }
}
