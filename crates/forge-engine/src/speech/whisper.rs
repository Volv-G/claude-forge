//! The `whisper-cli` side: argv, language mapping and output cleanup. Pure.
//!
//! The audio goes in on stdin (`-f -`) and the text comes out on stdout. The argv never has an
//! output-file flag (`-otxt`, `-of`, ...), so the engine has no reason to write anything to disk.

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

/// The arguments of one `whisper-cli` run.
pub fn build_args(model_path: &Path, threads: usize, lang: &str, gpu: bool) -> Vec<String> {
    let mut a = vec![
        "-m".to_string(),
        model_path.to_string_lossy().into_owned(),
        "-f".into(),
        "-".into(),
        "-t".into(),
        threads.clamp(1, 8).to_string(),
        "-l".into(),
        lang.to_string(),
        "-nt".into(),
        "-np".into(),
    ];
    if !gpu {
        a.push("-ng".into());
    }
    a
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
