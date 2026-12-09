//! Allow rules for a role's `allowed_tools`, derived from denied tool calls (docs/turns.md, "Denied tool calls").
//! A leaf module: pure string logic, no I/O.
//!
//! A denial is recorded as `Tool: detail` (see `runtime::DenialTracker`). [`suggest_rule`] turns it into the narrowest rule that
//! would have allowed the call; [`check_rule`] is the gate every rule passes before it is added to a role: broad rules (a bare
//! `Bash`, `Bash(*)`, a wildcard-only pattern, a permission mode) are refused.

/// The suggested rules of all `denials`, in order, without duplicates (calls without a safe rule add none).
pub fn suggest_rules(denials: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for r in denials.iter().filter_map(|d| suggest_rule(d)) {
        if !out.contains(&r) {
            out.push(r);
        }
    }
    out
}

/// The rule that would allow the denied call `denial` (`Tool: detail`), or `None` when no safe narrow rule exists.
///
/// `Write`, `Edit` and similar tools give the bare tool name; `mcp__...` tools their exact name; `Bash` a narrowed
/// `Bash(<program>:*)` from the first word of the command (never `Bash(*)`).
pub fn suggest_rule(denial: &str) -> Option<String> {
    let (tool, detail) = match denial.split_once(':') {
        // `mcp__server__tool: detail` has no further colon in the name; a Windows path in the detail is fine.
        Some((t, d)) => (t.trim(), d.trim()),
        None => (denial.trim(), ""),
    };
    if tool.is_empty() || tool.contains(char::is_whitespace) {
        return None;
    }
    let rule = if tool == "Bash" {
        bash_rule(detail)?
    } else {
        tool.to_string()
    };
    check_rule(&rule).ok()
}

/// `Bash(<program>:*)` from the first word of `command`; `None` when there is no usable program name.
fn bash_rule(command: &str) -> Option<String> {
    let first = command.split_whitespace().next()?;
    // Leading `VAR=value` assignments, subshells and operators don't name a program.
    if first.contains('=')
        || first.starts_with(['(', '$', '`', '&', '|', ';', '<', '>', '!', '{', '"', '\''])
    {
        return None;
    }
    // `./script.sh` and `C:\tools\x.exe` are used as typed (a bare name could allow another program).
    let program = first.trim_end_matches([';', '&', '|']);
    let ok = !program.is_empty()
        && program.chars().all(|c| {
            c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '\\' | ':' | '+' | '@')
        });
    // The `:` separator of `Bash(prog:*)` makes a `:` inside the program ambiguous.
    (ok && !program.contains(':')).then(|| format!("Bash({program}:*)"))
}

/// Validates a rule for a role's allowed tools and returns it trimmed. Refuses broad rules.
pub fn check_rule(rule: &str) -> Result<String, String> {
    let r = rule.trim();
    if r.is_empty() {
        return Err("the rule is empty".into());
    }
    if r.len() > 300 || r.contains(['\n', '\r', ',']) {
        return Err("the rule is too long or contains a newline or a comma".into());
    }
    let lower = r.to_ascii_lowercase();
    if lower.contains("bypasspermissions") || lower.contains("dangerously") {
        return Err("`bypassPermissions` is not a tool rule and cannot be added".into());
    }
    if r == "*" || r.chars().all(|c| matches!(c, '*' | ':' | '(' | ')')) {
        return Err("a wildcard rule is too broad".into());
    }
    let (name, inner) = match r.split_once('(') {
        Some((n, rest)) => {
            let inner = rest
                .strip_suffix(')')
                .ok_or_else(|| "the rule has an unclosed parenthesis".to_string())?;
            (n.trim(), Some(inner.trim()))
        }
        None => (r, None),
    };
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '*'))
        || name.contains('*') && !name.starts_with("mcp__")
    {
        return Err(format!("`{name}` is not a tool name"));
    }
    if name.eq_ignore_ascii_case("bash") || name.eq_ignore_ascii_case("powershell") {
        match inner {
            None => {
                return Err(format!(
                    "a bare `{name}` rule allows every command; narrow it, e.g. `{name}(git:*)`"
                ))
            }
            Some(i) => {
                let program = i
                    .strip_suffix(":*")
                    .or_else(|| i.strip_suffix(" *"))
                    .unwrap_or(i)
                    .trim();
                if program.is_empty() || program.chars().all(|c| matches!(c, '*' | ':')) {
                    return Err(format!("`{name}({i})` allows every command; name the program, e.g. `{name}(git:*)`"));
                }
                if program.starts_with('*') {
                    return Err(format!(
                        "`{name}({i})` starts with a wildcard and is too broad"
                    ));
                }
            }
        }
    }
    Ok(r.to_string())
}

/// Adds `rule` (already checked) to `tools` unless it is there; true when the list changed.
pub fn merge_rule(tools: &mut Vec<String>, rule: &str) -> bool {
    if tools.iter().any(|t| t.trim() == rule) {
        return false;
    }
    tools.push(rule.to_string());
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_exact_tool_names() {
        assert_eq!(suggest_rule("Write: a.rs").as_deref(), Some("Write"));
        assert_eq!(
            suggest_rule("Edit: C:\\work\\x.rs").as_deref(),
            Some("Edit")
        );
        assert_eq!(
            suggest_rule("mcp__forge-human__patch_page_state: {}").as_deref(),
            Some("mcp__forge-human__patch_page_state")
        );
        assert_eq!(suggest_rule("Write").as_deref(), Some("Write"));
    }

    #[test]
    fn narrows_bash_to_the_program() {
        assert_eq!(
            suggest_rule("Bash: mkdir out && ls").as_deref(),
            Some("Bash(mkdir:*)")
        );
        assert_eq!(
            suggest_rule("Bash:   git status").as_deref(),
            Some("Bash(git:*)")
        );
        assert_eq!(
            suggest_rule("Bash: ./build.sh --fast").as_deref(),
            Some("Bash(./build.sh:*)")
        );
        assert_eq!(suggest_rule("Bash: FOO=1 make").as_deref(), None);
        assert_eq!(suggest_rule("Bash: $(curl x)").as_deref(), None);
        assert_eq!(suggest_rule("Bash: ").as_deref(), None);
        assert_eq!(suggest_rule("Bash").as_deref(), None);
        assert_eq!(suggest_rule("not a tool: x"), None);
    }

    #[test]
    fn suggests_deduplicated_rules() {
        let d = [
            "Bash: git status".to_string(),
            "Bash: git log".to_string(),
            "Write: a".into(),
            "Bash: $(x)".into(),
        ];
        assert_eq!(suggest_rules(&d), ["Bash(git:*)", "Write"]);
    }

    #[test]
    fn refuses_broad_rules() {
        for bad in [
            "Bash",
            "Bash(*)",
            "Bash(:*)",
            "Bash(**)",
            "bash",
            "Bash(* )",
            "Bash(*:*)",
            "Bash( *)",
            "*",
            "bypassPermissions",
            "Bash(rm:*",
            "",
            "  ",
            "Read,Write",
            "(*)",
        ] {
            assert!(check_rule(bad).is_err(), "{bad:?} should be refused");
        }
    }

    #[test]
    fn accepts_narrow_rules() {
        for ok in [
            "Write",
            "Edit",
            "Bash(git:*)",
            "Bash(git status)",
            "mcp__forge-human__ask_human",
            "mcp__forge-human__*",
            "WebFetch(domain:example.com)",
        ] {
            assert_eq!(check_rule(ok).as_deref(), Ok(ok));
        }
        assert_eq!(check_rule("  Write ").as_deref(), Ok("Write"));
    }

    #[test]
    fn merges_without_duplicates() {
        let mut t = vec!["Read".to_string()];
        assert!(merge_rule(&mut t, "Write"));
        assert!(!merge_rule(&mut t, "Write"));
        assert_eq!(t, ["Read", "Write"]);
    }
}
