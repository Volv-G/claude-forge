//! The subtree walker: scans (counts, write warnings) and the caps.

use crate::common::USER;
use forge_grant_helper::fake::FakeSecurity;
use forge_grant_helper::tree;

#[test]
fn a_scan_counts_entries_and_never_crosses_a_junction() {
    let sec = FakeSecurity::new(USER);
    sec.add_dir("C:\\Users\\alice\\w");
    sec.add_file("C:\\Users\\alice\\w\\a.txt");
    sec.add_dir("C:\\Users\\alice\\w\\sub");
    sec.add_file("C:\\Users\\alice\\w\\sub\\b.txt");
    sec.add_dir("C:\\Users\\alice\\Elsewhere");
    for i in 0..10 {
        sec.add_file(&format!("C:\\Users\\alice\\Elsewhere\\f{i}.txt"));
    }
    sec.add_junction("C:\\Users\\alice\\w\\link", "C:\\Users\\alice\\Elsewhere");
    let s = tree::scan(&sec, "C:\\Users\\alice\\w", 50_000, false);
    assert_eq!(
        s.entries, 4,
        "a.txt, sub, sub\\b.txt and the junction itself"
    );
    assert!(!s.over_limit);
}

#[test]
fn a_scan_stops_one_past_the_limit() {
    let sec = FakeSecurity::new(USER);
    sec.add_dir("C:\\Users\\alice\\big");
    for i in 0..30 {
        sec.add_file(&format!("C:\\Users\\alice\\big\\f{i}.txt"));
    }
    let s = tree::scan(&sec, "C:\\Users\\alice\\big", 10, false);
    assert!(s.over_limit);
    assert_eq!(s.entries, 11);
}

#[test]
fn write_warnings_find_a_git_folder_and_scripts_anywhere_inside() {
    let sec = FakeSecurity::new(USER);
    sec.add_dir("C:\\Users\\alice\\proj");
    sec.add_dir("C:\\Users\\alice\\proj\\deep\\er");
    sec.add_dir("C:\\Users\\alice\\proj\\deep\\er\\.git");
    sec.add_file("C:\\Users\\alice\\proj\\deep\\er\\run.PS1");
    let s = tree::scan(&sec, "C:\\Users\\alice\\proj", 50_000, true);
    assert!(s.has_git && s.has_scripts);

    sec.add_dir("C:\\Users\\alice\\docs");
    sec.add_file("C:\\Users\\alice\\docs\\notes.txt");
    let s = tree::scan(&sec, "C:\\Users\\alice\\docs", 50_000, true);
    assert!(!s.has_git && !s.has_scripts);

    // The path of the target itself is not part of the relative path: a folder called `scripts.js` as the target
    // doesn't make its contents scripts.
    sec.add_dir("C:\\Users\\alice\\x.js");
    sec.add_file("C:\\Users\\alice\\x.js\\plain.txt");
    assert!(!tree::scan(&sec, "C:\\Users\\alice\\x.js", 50_000, true).has_scripts);
}
