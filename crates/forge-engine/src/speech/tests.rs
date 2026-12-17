use super::catalog::{self, ModelInfo};
use super::download::{self, Fetch};
use super::settings::{SettingsPatch, SettingsStore, SpeechSettings};
use super::wav::{self, WavError};
use super::whisper;
use sha2::{Digest, Sha256};
use std::io::Cursor;
use std::path::PathBuf;

struct Tmp(PathBuf);

impl Tmp {
    fn new() -> Tmp {
        let d = std::env::temp_dir().join(format!("forge-speech-unit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        Tmp(d)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn clip(samples: usize) -> Vec<u8> {
    wav::encode(&vec![100i16; samples], 16_000, 1, 16)
}

// ---- wav ----

#[test]
fn wav_accepts_16k_mono_s16() {
    assert_eq!(wav::validate(&clip(16_000)).unwrap().duration_ms, 1000);
    assert_eq!(
        wav::validate(&clip(16_000 * 30)).unwrap().duration_ms,
        30_000
    );
}

#[test]
fn wav_rejects_other_formats() {
    assert!(
        matches!(
            wav::validate(&wav::encode(&vec![0; 32_000], 16_000, 2, 16)),
            Err(WavError::Invalid(_))
        ),
        "stereo"
    );
    assert!(
        matches!(
            wav::validate(&wav::encode(&vec![0; 16_000], 44_100, 1, 16)),
            Err(WavError::Invalid(_))
        ),
        "44.1 kHz"
    );
    assert!(
        matches!(
            wav::validate(&wav::encode(&vec![0; 16_000], 16_000, 1, 8)),
            Err(WavError::Invalid(_))
        ),
        "8-bit"
    );
    let mut float = clip(16_000);
    float[20] = 3; // format tag: IEEE float
    assert!(
        matches!(wav::validate(&float), Err(WavError::Invalid(_))),
        "float"
    );
    assert!(matches!(
        wav::validate(b"not a wav at all"),
        Err(WavError::Invalid(_))
    ));
    assert!(matches!(wav::validate(&[]), Err(WavError::Invalid(_))));
}

#[test]
fn wav_rejects_truncated_and_mismatching_sizes() {
    let good = clip(16_000);
    assert!(
        matches!(
            wav::validate(&good[..good.len() - 10]),
            Err(WavError::Invalid(_))
        ),
        "truncated data"
    );
    let mut riff = good.clone();
    riff[4] = riff[4].wrapping_add(8);
    assert!(
        matches!(wav::validate(&riff), Err(WavError::Invalid(_))),
        "RIFF size wrong"
    );
    let mut data = good.clone();
    data[40..44].copy_from_slice(&(1_000_000u32).to_le_bytes());
    assert!(
        matches!(wav::validate(&data), Err(WavError::Invalid(_))),
        "data size beyond the file"
    );
    let mut odd = good;
    odd[40..44].copy_from_slice(&(31_999u32).to_le_bytes());
    assert!(
        matches!(wav::validate(&odd), Err(WavError::Invalid(_))),
        "half a sample"
    );
}

#[test]
fn wav_enforces_the_length_and_size_limits() {
    assert!(
        matches!(wav::validate(&clip(4_000)), Err(WavError::Size(_))),
        "250 ms is too short"
    );
    assert!(wav::validate(&clip(4_800)).is_ok(), "300 ms is the minimum");
    assert!(
        matches!(wav::validate(&clip(16_000 * 121)), Err(WavError::Size(_))),
        "121 s is too long"
    );
    assert!(
        wav::validate(&clip(16_000 * 120)).is_ok(),
        "120 s is the maximum"
    );
    assert!(
        matches!(wav::validate(&clip(2_200_000)), Err(WavError::Size(_))),
        "over 4 MB"
    );
}

// ---- whisper ----

fn model(name: &str) -> &'static ModelInfo {
    catalog::find(name).unwrap()
}

fn args(threads: usize, lang: &str, gpu: bool, prompt: Option<&str>) -> Vec<String> {
    whisper::build_args(
        std::path::Path::new("m.bin"),
        std::path::Path::new("clip.wav"),
        threads,
        lang,
        gpu,
        prompt,
    )
}

#[test]
fn argv_reads_the_clip_file_and_forces_the_cpu() {
    let a = args(4, "auto", false, None);
    let joined = a.join(" ");
    assert!(joined.contains("-f clip.wav"), "{joined}");
    assert!(!joined.contains("-f -"), "no stdin input: {joined}");
    assert!(a.contains(&"-ng".to_string()), "no GPU by default");
    assert!(joined.contains("-l auto"));
    assert!(!a.contains(&"--prompt".to_string()), "no prompt given");
    assert!(
        !args(4, "en", true, None).contains(&"-ng".to_string()),
        "gpu on"
    );
}

#[test]
fn argv_passes_the_prompt() {
    let a = args(4, "en", false, Some("Hi. Yes?"));
    let pos = a.iter().position(|x| x == "--prompt").unwrap();
    assert_eq!(a[pos + 1], "Hi. Yes?");
}

#[test]
fn prompt_only_for_english_clips_of_enough_length() {
    assert!(whisper::prompt_for("en", 1_500).is_some());
    assert!(whisper::prompt_for("en", 1_499).is_none(), "short clip");
    assert!(
        whisper::prompt_for("de", 10_000).is_none(),
        "other language"
    );
    assert!(
        whisper::prompt_for("auto", 10_000).is_none(),
        "auto language"
    );
}

#[test]
fn prompt_leak_guard_drops_the_echoed_prompt_only() {
    let p = whisper::PUNCTUATION_PROMPT;
    assert!(whisper::is_prompt_leak(p, p));
    assert!(whisper::is_prompt_leak(
        "hello how are you i'm fine thanks",
        p
    ));
    assert!(whisper::is_prompt_leak("Hello. How are you?", p));
    assert!(
        !whisper::is_prompt_leak("Hello.", p),
        "a short real word stays"
    );
    assert!(!whisper::is_prompt_leak("", p));
    assert!(!whisper::is_prompt_leak("Please send the report today.", p));
}

#[test]
fn clip_file_is_deleted_on_drop_and_swept_at_startup() {
    let tmp = Tmp::new();
    let dir = tmp.0.join("tmp");
    let clip = super::tempclip::TempClip::create(&dir, b"RIFFdata").unwrap();
    let path = clip.path().to_path_buf();
    assert_eq!(std::fs::read(&path).unwrap(), b"RIFFdata");
    drop(clip);
    assert!(!path.exists(), "deleted on drop");

    // Two clips have different random names.
    let a = super::tempclip::TempClip::create(&dir, b"a").unwrap();
    let b = super::tempclip::TempClip::create(&dir, b"b").unwrap();
    assert_ne!(a.path(), b.path());
    // Leftovers of a crashed run: forget the guards, then sweep. Other files stay.
    let (pa, pb) = (a.path().to_path_buf(), b.path().to_path_buf());
    std::mem::forget(a);
    std::mem::forget(b);
    std::fs::write(dir.join("keep.txt"), b"x").unwrap();
    assert_eq!(super::tempclip::sweep(&dir), 2);
    assert!(!pa.exists() && !pb.exists());
    assert!(dir.join("keep.txt").exists());
    assert_eq!(super::tempclip::sweep(&tmp.0.join("missing")), 0);
}

#[test]
fn argv_clamps_threads_and_never_has_an_output_file_flag() {
    let a = args(64, "en", false, None);
    let pos = a.iter().position(|x| x == "-t").unwrap();
    assert_eq!(a[pos + 1], "8");
    let a = args(0, "en", false, None);
    assert_eq!(a[a.iter().position(|x| x == "-t").unwrap() + 1], "1");
    for arg in &a {
        assert!(
            !arg.starts_with("-o") && arg != "-of" && arg != "-fp",
            "output flag {arg}"
        );
    }
}

#[test]
fn language_maps_to_the_primary_subtag() {
    let small = model("small-q5_1");
    assert_eq!(whisper::language_for(Some("en-US"), small).unwrap(), "en");
    assert_eq!(whisper::language_for(Some("de_DE"), small).unwrap(), "de");
    assert_eq!(whisper::language_for(Some("nb-NO"), small).unwrap(), "no");
    assert_eq!(whisper::language_for(None, small).unwrap(), "auto");
    assert_eq!(whisper::language_for(Some("  "), small).unwrap(), "auto");
}

#[test]
fn unknown_languages_and_english_only_models_are_rejected() {
    let small = model("small-q5_1");
    assert!(whisper::language_for(Some("xx-YY"), small).is_err());
    assert!(whisper::language_for(Some("-x --evil"), small).is_err());
    let en = model("small.en-q5_1");
    assert!(whisper::language_for(Some("de"), en).is_err());
    assert_eq!(whisper::language_for(Some("en-GB"), en).unwrap(), "en");
    assert_eq!(whisper::language_for(None, en).unwrap(), "en");
}

#[test]
fn output_cleanup_removes_markers_and_caps_the_length() {
    assert_eq!(
        whisper::clean_output(" Hello there.\n [BLANK_AUDIO]\n How are you? \n"),
        "Hello there. How are you?"
    );
    assert_eq!(whisper::clean_output("[ Silence ]"), "");
    assert_eq!(whisper::clean_output("(music) hi"), "hi");
    assert_eq!(whisper::clean_output(""), "");
    assert_eq!(
        whisper::clean_output("an unclosed [bracket stays"),
        "an unclosed [bracket stays"
    );
    let long = "word ".repeat(1000);
    assert!(whisper::clean_output(&long).chars().count() <= whisper::MAX_TEXT_LEN);
}

// ---- settings ----

#[test]
fn settings_patch_is_validated() {
    let d = SpeechSettings::default();
    assert!(!d.enabled && !d.gpu);
    let s = d
        .patched(&SettingsPatch {
            enabled: Some(true),
            model: Some("base-q5_1".into()),
            threads: Some(1),
            ..Default::default()
        })
        .unwrap();
    assert!(s.enabled && s.model == "base-q5_1" && s.threads == 1);
    assert!(
        d.patched(&SettingsPatch {
            model: Some("tiny".into()),
            ..Default::default()
        })
        .is_err(),
        "unknown model"
    );
    assert!(d
        .patched(&SettingsPatch {
            threads: Some(0),
            ..Default::default()
        })
        .is_err());
    assert!(d
        .patched(&SettingsPatch {
            threads: Some(9),
            ..Default::default()
        })
        .is_err());
    assert!(d
        .patched(&SettingsPatch {
            threads: Some(super::settings::max_threads() + 1),
            ..Default::default()
        })
        .is_err());
    let b = d
        .patched(&SettingsPatch {
            binary: Some(" C:/tools/whisper-cli.exe ".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(b.binary.as_deref(), Some("C:/tools/whisper-cli.exe"));
    assert_eq!(
        b.patched(&SettingsPatch {
            binary: Some("".into()),
            ..Default::default()
        })
        .unwrap()
        .binary,
        None
    );
    assert!(d
        .patched(&SettingsPatch {
            binary: Some("a\nb".into()),
            ..Default::default()
        })
        .is_err());
}

#[test]
fn settings_survive_a_restart_and_fall_back_when_the_file_is_bad() {
    let t = Tmp::new();
    let store = SettingsStore::open(&t.0);
    assert_eq!(store.get(), SpeechSettings::default(), "no file");
    store
        .update(&SettingsPatch {
            enabled: Some(true),
            gpu: Some(true),
            ..Default::default()
        })
        .unwrap();
    let again = SettingsStore::open(&t.0).get();
    assert!(again.enabled && again.gpu);
    assert!(store
        .update(&SettingsPatch {
            model: Some("nope".into()),
            ..Default::default()
        })
        .is_err());
    assert!(store.get().enabled, "a rejected patch changes nothing");

    std::fs::write(t.0.join("settings.json"), b"{ not json").unwrap();
    assert_eq!(
        SettingsStore::open(&t.0).get(),
        SpeechSettings::default(),
        "corrupt file"
    );
    std::fs::write(
        t.0.join("settings.json"),
        br#"{"enabled": true, "model": "gone", "threads": 999}"#,
    )
    .unwrap();
    let s = SettingsStore::open(&t.0).get();
    assert!(s.enabled);
    assert_eq!(s.model, catalog::DEFAULT_MODEL);
    assert!(s.threads >= 1 && s.threads <= super::settings::max_threads());
}

// ---- catalogue ----

#[test]
fn the_catalogue_is_well_formed() {
    let mut names = std::collections::HashSet::new();
    for m in catalog::MODELS {
        assert!(names.insert(m.name), "duplicate {}", m.name);
        assert!(m.size > 1_000_000);
        assert_eq!(m.sha256.len(), 64);
        assert!(
            m.sha256
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "{}",
            m.name
        );
        assert!(
            m.url()
                .starts_with("https://huggingface.co/ggerganov/whisper.cpp/resolve/"),
            "{}",
            m.url()
        );
        assert!(m.url().contains(catalog::COMMIT), "pinned to a commit");
        assert!(m.file.ends_with(".bin") && !m.file.contains('/') && !m.file.contains('\\'));
    }
    assert!(catalog::find(catalog::DEFAULT_MODEL).is_some());
    assert_eq!(catalog::MODELS.iter().filter(|m| m.recommended).count(), 1);
}

// ---- download ----

struct FakeFetch(Vec<u8>);

impl Fetch for FakeFetch {
    fn open(&self, url: &str) -> Result<Box<dyn std::io::Read + Send>, String> {
        assert!(
            url.starts_with("https://huggingface.co/ggerganov/whisper.cpp/resolve/"),
            "only catalogue URLs: {url}"
        );
        Ok(Box::new(Cursor::new(self.0.clone())))
    }
}

fn fake_model(data: &[u8]) -> ModelInfo {
    let sha: String = Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let sha: &'static str = Box::leak(sha.into_boxed_str());
    ModelInfo {
        name: "fake",
        file: "ggml-fake.bin",
        size: data.len() as u64,
        sha256: sha,
        license: "MIT",
        english_only: false,
        recommended: false,
        memory_bytes: 1 << 30,
        timeout_factor: 2,
    }
}

#[test]
fn a_good_download_is_renamed_into_place() {
    let t = Tmp::new();
    let data = vec![7u8; 300_000];
    let m = fake_model(&data);
    let seen = std::sync::atomic::AtomicU64::new(0);
    download::download(&FakeFetch(data.clone()), &m, &t.0, &|n| {
        seen.store(n, std::sync::atomic::Ordering::Relaxed)
    })
    .unwrap();
    assert_eq!(std::fs::read(download::model_path(&t.0, &m)).unwrap(), data);
    assert!(!download::part_path(&t.0, &m).exists());
    assert_eq!(seen.load(std::sync::atomic::Ordering::Relaxed), 300_000);
    assert_eq!(
        download::hash_file(&download::model_path(&t.0, &m)).unwrap(),
        m.sha256
    );
}

#[test]
fn a_bad_hash_an_oversize_or_a_short_body_leaves_no_model() {
    let t = Tmp::new();
    let data = vec![7u8; 100_000];
    let m = fake_model(&data);
    let mut tampered = data.clone();
    tampered[5] ^= 1;
    assert!(download::download(&FakeFetch(tampered), &m, &t.0, &|_| {})
        .unwrap_err()
        .contains("checksum"));
    assert!(
        download::download(&FakeFetch(vec![7u8; 100_001]), &m, &t.0, &|_| {})
            .unwrap_err()
            .contains("larger")
    );
    assert!(
        download::download(&FakeFetch(vec![7u8; 99_999]), &m, &t.0, &|_| {})
            .unwrap_err()
            .contains("incomplete")
    );
    assert!(!download::model_path(&t.0, &m).exists(), "no model");
    assert!(!download::part_path(&t.0, &m).exists(), "no part file");
}

#[test]
fn the_engine_timeout_scales_with_the_clip_and_is_capped() {
    let small = model("small-q5_1");
    assert_eq!(super::engine_timeout(small, 2_000).as_secs(), 9);
    assert_eq!(super::engine_timeout(small, 120_000).as_secs(), 60);
    assert_eq!(
        super::engine_timeout(model("large-v3-turbo-q5_0"), 10_000).as_secs(),
        45
    );
}
