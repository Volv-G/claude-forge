//! The models Forge can download: pinned URL, size and SHA-256 (from the repository's LFS metadata).
//! Only these URLs are ever fetched.

/// The commit of `ggerganov/whisper.cpp` on Hugging Face the URLs are pinned to.
pub const COMMIT: &str = "5359861c739e955e79d9a303bcbc70fb988958b1";

/// Every catalogue URL starts with this.
pub fn url_prefix() -> String {
    format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/{COMMIT}/")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelInfo {
    pub name: &'static str,
    pub file: &'static str,
    pub size: u64,
    pub sha256: &'static str,
    pub license: &'static str,
    /// Only transcribes English (`*.en` models).
    pub english_only: bool,
    pub recommended: bool,
    /// Memory cap of the engine process, in bytes.
    pub memory_bytes: usize,
    /// Timeout factor per second of audio (the large model is slow on a CPU).
    pub timeout_factor: u32,
}

impl ModelInfo {
    pub fn url(&self) -> String {
        format!("{}{}", url_prefix(), self.file)
    }
}

const GB: usize = 1024 * 1024 * 1024;

pub const MODELS: &[ModelInfo] = &[
    ModelInfo {
        name: "base-q5_1",
        file: "ggml-base-q5_1.bin",
        size: 59_707_625,
        sha256: "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898",
        license: "MIT",
        english_only: false,
        recommended: false,
        memory_bytes: GB,
        timeout_factor: 2,
    },
    ModelInfo {
        name: "small-q5_1",
        file: "ggml-small-q5_1.bin",
        size: 190_085_487,
        sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
        license: "MIT",
        english_only: false,
        recommended: true,
        memory_bytes: GB,
        timeout_factor: 2,
    },
    ModelInfo {
        name: "small.en-q5_1",
        file: "ggml-small.en-q5_1.bin",
        size: 190_098_681,
        sha256: "bfdff4894dcb76bbf647d56263ea2a96645423f1669176f4844a1bf8e478ad30",
        license: "MIT",
        english_only: true,
        recommended: false,
        memory_bytes: GB,
        timeout_factor: 2,
    },
    ModelInfo {
        name: "large-v3-turbo-q5_0",
        file: "ggml-large-v3-turbo-q5_0.bin",
        size: 574_041_195,
        sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
        license: "MIT",
        english_only: false,
        recommended: false,
        memory_bytes: 3 * GB,
        timeout_factor: 4,
    },
];

pub const DEFAULT_MODEL: &str = "small-q5_1";

pub fn find(name: &str) -> Option<&'static ModelInfo> {
    MODELS.iter().find(|m| m.name == name)
}
