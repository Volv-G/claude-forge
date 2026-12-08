//! What the user is shown: plain text, no markup, the facts that make a request recognisable.

use crate::common::*;
use forge_grant_helper::dialog::{build_prompt, Prompt};
use forge_grant_helper::inspect::{inspect_request, reference};
use forge_grant_helper::security::Security;
use forge_grants::{GrantRequest, Limits, Risk};

fn prompt_for(r: &Rig, req: &GrantRequest) -> Prompt {
    let refs = reference(&config(), &r.sec.reference_base().unwrap());
    let insp = inspect_request(r.sec.as_ref(), &refs, req).unwrap();
    build_prompt(req, &insp, &Limits::default())
}

#[test]
fn the_dialog_text_has_the_facts_and_no_markup() {
    let r = rig();
    let dir = taxes(&r.sec);
    let p = prompt_for(&r, &request("G1", "fs_write", dir));
    let text = p.text(t0());
    assert!(text.contains(dir));
    assert!(text.contains("role \"coder\" (worker coder-2)"));
    assert!(text.contains("(as reported by Forge)"));
    assert!(text.contains("the agent's own words, not checked"));
    assert!(text.contains("Everything running as the Forge account"));
    assert!(
        text.contains("handed over to you"),
        "write requests say what happens to the files"
    );
    for markup in ["<a", "href", "</", "http://", "https://", "&lt;"] {
        assert!(!text.contains(markup), "no hyperlink or markup: {markup}");
        assert!(!p.title.contains(markup));
    }
    assert!(p.title.contains("WRITE") && p.title.contains("Elevated"));
}

#[test]
fn read_requests_say_read_and_normal() {
    let r = rig();
    let dir = taxes(&r.sec);
    let p = prompt_for(&r, &request("G1", "fs_read", dir));
    assert!(p.title.contains("READ") && p.title.contains("Normal"));
    assert!(!p.needs_reauth);
    assert_eq!(p.name, "2025");
    assert_eq!(p.durations_s, [900, 3600, 4 * 3600, 24 * 3600]);
    assert_eq!(p.default_s, 3600);
}

#[test]
fn control_and_bidi_characters_are_stripped_from_everything_shown() {
    let r = rig();
    let dir = taxes(&r.sec);
    let mut req = request("G1", "fs_read", dir);
    req.reason = "\u{202e}evil\u{200b}\r\n\u{7}reason".into();
    req.requester.role = Some("co\u{2066}der\n".into());
    let p = prompt_for(&r, &req);
    let text = p.text(t0());
    for c in ['\u{202e}', '\u{200b}', '\u{7}', '\r', '\u{2066}'] {
        assert!(!text.contains(c), "{c:?}");
    }
    assert!(p.reason.starts_with("evil"));
}

#[test]
fn a_path_that_resolves_elsewhere_is_flagged_and_at_least_elevated() {
    let r = rig();
    r.sec.add_dir("C:\\Users\\alice\\Documents\\real");
    r.sec.add_dir("C:\\Users\\alice\\work");
    r.sec.add_junction(
        "C:\\Users\\alice\\work\\shortcut",
        "C:\\Users\\alice\\Documents\\real",
    );
    let p = prompt_for(
        &r,
        &request("G1", "fs_read", "C:\\Users\\alice\\work\\shortcut"),
    );
    assert_eq!(p.path, "C:\\Users\\alice\\Documents\\real");
    assert_eq!(
        p.requested_path.as_deref(),
        Some("C:\\Users\\alice\\work\\shortcut")
    );
    assert!(p.risk >= Risk::Elevated);
    assert!(p.text(t0()).contains("resolves elsewhere"));
}

#[test]
fn non_ascii_characters_in_the_path_are_listed() {
    let r = rig();
    r.sec.add_dir("C:\\Users\\alice\\Documents\\r\u{0435}ports");
    let p = prompt_for(
        &r,
        &request(
            "G1",
            "fs_read",
            "C:\\Users\\alice\\Documents\\r\u{0435}ports",
        ),
    );
    assert_eq!(p.non_ascii, ["U+0435 \u{0435}"]);
    assert!(p.text(t0()).contains("non-ASCII"));
}

#[test]
fn dangerous_requests_state_the_scope_and_need_reauthentication() {
    let r = rig();
    r.sec.add_dir("C:\\Users\\alice\\Downloads");
    for i in 0..3 {
        r.sec
            .add_file(&format!("C:\\Users\\alice\\Downloads\\f{i}.zip"));
    }
    let p = prompt_for(&r, &request("G1", "fs_read", "C:\\Users\\alice\\Downloads"));
    assert_eq!(p.risk, Risk::Dangerous);
    assert!(p.needs_reauth);
    assert_eq!(
        p.durations_s,
        [900, 3600],
        "nothing over an hour is offered"
    );
    let t = p.text(t0());
    assert!(t.contains("your whole Downloads folder") && t.contains("3 files"));
    assert!(t.contains("prove who you are"));
}

#[test]
fn write_warnings_show_for_git_and_scripts() {
    let r = rig();
    let dir = taxes(&r.sec);
    r.sec.add_dir(&format!("{dir}\\.git"));
    r.sec.add_file(&format!("{dir}\\build.ps1"));
    let t = prompt_for(&r, &request("G1", "fs_write", dir)).text(t0());
    assert!(t.contains("git repository") && t.contains("scripts or programs"));
}

#[test]
fn run_only_is_offered_to_executions_that_asked_for_it() {
    let r = rig();
    let dir = taxes(&r.sec);
    assert!(prompt_for(&r, &request_as("G1", "fs_read", dir, "exec", "run")).allow_run_only);
    assert!(!prompt_for(&r, &request_as("G1", "fs_read", dir, "exec", "timed")).allow_run_only);
    assert!(!prompt_for(&r, &request_as("G1", "fs_read", dir, "prime", "timed")).allow_run_only);
}
