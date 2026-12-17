//! The `whisper-cli` side: argv, language mapping and output cleanup. Pure.
//!
//! The audio is a short-lived temp file (`-f <path>`, see `tempclip`; `-f -` gives no text in v1.9.2) and the
//! text comes out on stdout. The argv never has an output-file flag (`-otxt`, `-of`, ...), so the engine
//! writes nothing itself.

use super::catalog::ModelInfo;
use std::path::Path;

/// The text a clip can give back at most.
pub const MAX_TEXT_LEN: usize = 2_000;

/// Whisper's language codes.
const LANGUAGES: &[&str] = &[
    "en", "zh", "de", "es", "ru", "ko", "fr", "ja", "pt", "tr", "pl", "ca", "nl", "ar", "sv", "it",
    "id", "hi", "fi", "vi", "he", "uk", "el", "ms", "cs", "ro", "da", "hu", "ta", "no", "th", "ur",
    "hr", "bg", "lt", "la", "mi", "ml", "cy", "sk", "te", "fa", "lv", "bn", "sr", "az", "sl", "kn",
    "et", "mk", "br", "eu", "is", "hy", "ne", "mn", "bs", "kk", "sq", "sw", "gl", "mr", "pa", "si",
    "km", "sn", "yo", "so", "af", "oc", "ka", "be", "tg", "sd", "gu", "am", "yi", "lo", "uz", "fo",
    "ht", "ps", "tk", "nn", "mt", "sa", "lb", "my", "bo", "tl", "mg", "as", "tt", "haw", "ln",
    "ha", "ba", "jw", "su", "yue",
];

/// Why a language can't be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageError(pub String);

/// The `-l` value for a BCP 47 tag: its primary subtag (`en-US` -> `en`). No tag means `auto`.
/// A language Whisper doesn't know, or one an English-only model can't do, is an error: nothing is guessed.
pub fn language_for(tag: Option<&str>, model: &ModelInfo) -> Result<String, LanguageError> {
    let tag = tag.map(str::trim).filter(|t| !t.is_empty());
    let Some(tag) = tag else {
        return if model.english_only {
            Ok("en".into())
        } else {
            Ok("auto".into())
        };
    };
    let primary = tag
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let primary = match primary.as_str() {
        "nb" => "no".to_string(),
        "iw" => "he".to_string(),
        _ => primary,
    };
    if !LANGUAGES.contains(&primary.as_str()) {
        return Err(LanguageError(
            "the language isn't supported by the speech engine".into(),
        ));
    }
    if model.english_only && primary != "en" {
        return Err(LanguageError(format!(
            "the model `{}` only understands English",
            model.name
        )));
    }
    Ok(primary)
}

/// A neutral initial prompt: it shows the model punctuation and capitals. English only (it would pull
/// `auto` detection and other languages towards English).
pub const PUNCTUATION_PROMPT: &str = "Hello. How are you? I'm fine, thanks.";

/// Clips shorter than this get no prompt: on short clips Whisper tends to echo it.
pub const PROMPT_MIN_MS: u64 = 1_500;

/// The initial prompt for a clip, if any.
pub fn prompt_for(lang: &str, duration_ms: u64) -> Option<&'static str> {
    (lang == "en" && duration_ms >= PROMPT_MIN_MS).then_some(PUNCTUATION_PROMPT)
}

/// The arguments of one `whisper-cli` run, reading the WAV at `input`.
pub fn build_args(
    model_path: &Path,
    input: &Path,
    threads: usize,
    lang: &str,
    gpu: bool,
    prompt: Option<&str>,
) -> Vec<String> {
    let mut a = vec![
        "-m".to_string(),
        model_path.to_string_lossy().into_owned(),
        "-f".into(),
        input.to_string_lossy().into_owned(),
        "-t".into(),
        threads.clamp(1, 8).to_string(),
        "-l".into(),
        lang.to_string(),
        "-nt".into(),
        "-np".into(),
    ];
    if let Some(p) = prompt {
        a.push("--prompt".into());
        a.push(p.to_string());
    }
    if !gpu {
        a.push("-ng".into());
    }
    a
}

/// Whether `text` is just the prompt echoed back (or a piece of it): then nothing was heard.
pub fn is_prompt_leak(text: &str, prompt: &str) -> bool {
    fn norm(s: &str) -> String {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    }
    let (t, p) = (norm(text), norm(prompt));
    // A short piece ("Hello.") may be what was really said: only the whole prompt or a long part counts.
    !t.is_empty() && (t == p || (t.len() >= 12 && p.contains(&t)))
}

/// What the engine printed, as text: lines joined, non-speech markers (`[BLANK_AUDIO]`, `(music)`,
/// `[ Silence ]`) removed, spaces collapsed, cut at [`MAX_TEXT_LEN`].
pub fn clean_output(raw: &str) -> String {
    let mut text = String::with_capacity(raw.len());
    // Drop `[...]` and `(...)` groups of at most 60 characters; a longer or unclosed one stays.
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let close = match c {
            '[' => Some(']'),
            '(' => Some(')'),
            _ => None,
        };
        if let Some(close) = close {
            if let Some(end) = chars[i + 1..].iter().take(61).position(|x| *x == close) {
                i += end + 2;
                text.push(' ');
                continue;
            }
        }
        text.push(if c == '\n' || c == '\r' || c == '\t' {
            ' '
        } else {
            c
        });
        i += 1;
    }
    let joined = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('♪', "");
    let joined = joined.trim();
    joined
        .chars()
        .take(MAX_TEXT_LEN)
        .collect::<String>()
        .trim_end()
        .to_string()
}
