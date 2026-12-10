//! Started elevated? Instead of failing, the helper restarts itself as the interactive user (the shell's token, no
//! credentials involved) and exits. The decision is here (pure); the Windows layer does the restart (`win/relaunch.rs`).

use crate::keyerr::{Elevation, ELEVATED_MESSAGE};

/// Added to the command line of the restarted process: a helper that is still elevated after one restart refuses
/// instead of restarting forever.
pub const RELAUNCHED_FLAG: &str = "--relaunched";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Not elevated: go on.
    Continue,
    /// Restart as the interactive user, then exit.
    Relaunch,
    /// Can't go on and can't restart: say why.
    Refuse(String),
}

/// Which commands restart themselves when elevated. The others are meant for an administrator (`uninstall` needs
/// nothing special but must work from any shell; `admin-setup`, `boot-cleanup` and `repair-dpapi` are the elevated actions).
pub fn relaunches(cmd: &str) -> bool {
    matches!(
        cmd,
        "run" | "install" | "pair" | "init" | "selfcheck" | "legacy-scan"
    )
}

/// `can_relaunch`: a running shell (Explorer) whose user is this process's user was found.
pub fn decide(e: Elevation, already_relaunched: bool, can_relaunch: bool) -> Action {
    if !e.refuses() {
        return Action::Continue;
    }
    if already_relaunched {
        return Action::Refuse(format!(
            "The helper restarted itself as your normal user but is still elevated. {ELEVATED_MESSAGE}"
        ));
    }
    if can_relaunch {
        Action::Relaunch
    } else {
        Action::Refuse(format!(
            "The helper was started as administrator and can't restart itself as your normal user (no desktop shell of your account was found). {ELEVATED_MESSAGE}"
        ))
    }
}

/// The arguments of the restarted process: the same, plus [`RELAUNCHED_FLAG`].
pub fn relaunch_args(args: &[String]) -> Vec<String> {
    let mut v: Vec<String> = args
        .iter()
        .filter(|a| *a != RELAUNCHED_FLAG)
        .cloned()
        .collect();
    v.push(RELAUNCHED_FLAG.into());
    v
}

/// The message when the restart itself failed.
pub fn failed(why: &str) -> String {
    format!("The helper was started as administrator and could not restart itself as your normal user ({why}). {ELEVATED_MESSAGE}")
}

/// One argument of a command line, quoted for `CreateProcess` (`CommandLineToArgvW` rules).
pub fn quote_arg(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '"']) {
        return a.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for c in a.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            c => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_continues_elevated_relaunches_once() {
        assert_eq!(decide(Elevation::Normal, false, true), Action::Continue);
        assert_eq!(decide(Elevation::Elevated, false, true), Action::Relaunch);
        assert_eq!(decide(Elevation::Unknown, false, true), Action::Relaunch);
        assert!(
            matches!(decide(Elevation::Elevated, true, true), Action::Refuse(m) if m.contains("still elevated"))
        );
    }

    #[test]
    fn no_shell_means_a_clear_message() {
        let Action::Refuse(m) = decide(Elevation::Elevated, false, false) else {
            panic!("expected a refusal")
        };
        assert!(m.contains("normal (not administrator)") && m.contains("shell of your account"));
    }

    #[test]
    fn only_user_commands_relaunch() {
        for c in ["run", "install", "pair"] {
            assert!(relaunches(c));
        }
        for c in ["repair-dpapi", "admin-setup", "boot-cleanup", "uninstall"] {
            assert!(!relaunches(c), "{c}");
        }
    }

    #[test]
    fn the_flag_is_added_once() {
        let a = relaunch_args(&["run".into(), "--dir".into(), "C:\\a b".into()]);
        assert_eq!(a.last().unwrap(), RELAUNCHED_FLAG);
        assert_eq!(
            relaunch_args(&a)
                .iter()
                .filter(|x| *x == RELAUNCHED_FLAG)
                .count(),
            1
        );
    }

    #[test]
    fn arguments_are_quoted() {
        assert_eq!(quote_arg("run"), "run");
        assert_eq!(quote_arg("C:\\a b"), "\"C:\\a b\"");
        assert_eq!(quote_arg("a\"b"), "\"a\\\"b\"");
        assert_eq!(
            quote_arg("C:\\dir with space\\"),
            "\"C:\\dir with space\\\\\""
        );
        assert_eq!(quote_arg(""), "\"\"");
    }
}
