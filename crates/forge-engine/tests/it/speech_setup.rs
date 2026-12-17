//! The pinned dictation engine (`deploy/speech-engine.json`) and the places that quote it: docs/speech.md must name
//! the same version, URL, size and hash, and the setup scripts must read the manifest rather than repeat the values.
//! Nothing is downloaded.

use std::path::PathBuf;

fn repo(rel: &str) -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[test]
fn manifest_is_well_formed_and_matches_the_docs() {
    let m: serde_json::Value = serde_json::from_str(&repo("deploy/speech-engine.json")).unwrap();
    let version = m["version"].as_str().unwrap();
    let url = m["url"].as_str().unwrap();
    let size = m["size"].as_u64().unwrap();
    let sha = m["sha256"].as_str().unwrap();
    assert!(url.starts_with("https://github.com/ggml-org/whisper.cpp/releases/download/"));
    assert!(url.contains(&format!("/{version}/")) && url.ends_with("whisper-bin-x64.zip"));
    assert_eq!(sha.len(), 64);
    assert!(sha
        .chars()
        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    let files: Vec<&str> = m["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    assert!(files.contains(&"whisper-cli.exe"));

    let doc = repo("docs/speech.md");
    assert!(
        doc.contains(&format!("**{version}**")),
        "docs/speech.md names another version"
    );
    assert!(doc.contains(url), "docs/speech.md quotes another URL");
    assert!(doc.contains(sha), "docs/speech.md quotes another SHA-256");
    assert!(
        doc.contains(&format!("{size} bytes")),
        "docs/speech.md quotes another size"
    );
}

#[test]
fn setup_scripts_use_the_manifest_and_verify_before_unzipping() {
    let script = repo("deploy/install-speech-engine.ps1");
    assert!(script.contains("speech-engine.json"));
    assert!(
        !script.contains("https://"),
        "the URL belongs in the manifest only"
    );
    let check = script.find("Get-FileHash").expect("hash check");
    let unzip = script.find("OpenRead").expect("unzip");
    assert!(
        check < unzip,
        "the hash must be checked before the zip is opened"
    );
    assert!(script.contains("engine-version.txt"));
    let service = repo("deploy/install-service.ps1");
    assert!(service.contains("NoSpeechEngine") && service.contains("install-speech-engine.ps1"));
}
