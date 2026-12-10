//! What an attachment may be: safe file names, the type policy (extension AND content) and the
//! refusals with the messages the UI shows as they are.

use crate::types::attachments::{AttachmentSettings, FileKind};
use std::fmt;

/// Longest stored file name, in characters (the extension is kept).
pub const MAX_SAFE_NAME_CHARS: usize = 120;
/// Longest original name kept as metadata, in characters.
pub const MAX_ORIGINAL_NAME_CHARS: usize = 255;

/// Extensions never accepted unless the project allows them: programs and scripts Windows runs
/// directly, installers, shortcuts and registry files.
pub const BUILTIN_DENY: &[&str] = &[
    "exe",
    "dll",
    "sys",
    "drv",
    "msi",
    "msp",
    "msix",
    "appx",
    "appxbundle",
    "bat",
    "cmd",
    "com",
    "scr",
    "pif",
    "cpl",
    "ps1",
    "psm1",
    "psd1",
    "vbs",
    "vbe",
    "jse",
    "wsf",
    "wsh",
    "hta",
    "lnk",
    "url",
    "reg",
    "jar",
    "inf",
    "scf",
    "gadget",
    "application",
    "msc",
];

/// Text: documents, data and source code (`js`/`mjs` are source code to review; the content
/// check makes sure they are text). An empty extension (`Makefile`, `LICENSE`) is text too.
pub const TEXT_EXTENSIONS: &[&str] = &[
    "txt", "md", "markdown", "csv", "tsv", "json", "jsonl", "yaml", "yml", "xml", "html", "htm", "log", "ini", "toml", "cfg", "conf", "example", "rs", "py",
    "ts", "tsx", "js", "mjs", "cjs", "jsx", "go", "java", "kt", "c", "h", "cpp", "hpp", "cs", "rb", "php", "swift", "scala", "sql", "sh", "css", "scss",
    "less", "vue", "svelte", "r", "lua", "dart", "proto", "graphql", "diff", "patch",
];
pub const OFFICE_EXTENSIONS: &[&str] = &["docx", "xlsx", "pptx", "odt", "ods", "odp"];
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp"];

/// Why an upload or a message's files were refused. `Display` is the message for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// A denied type (built in or by the project).
    Denied {
        name: String,
        ext: String,
        by_project: bool,
    },
    /// An extension that isn't on any list.
    NotAllowed {
        ext: String,
    },
    /// The content doesn't match the extension.
    ContentMismatch {
        name: String,
        expected: &'static str,
    },
    Empty {
        name: String,
    },
    TooLarge {
        name: String,
        limit_mb: u32,
    },
    /// The project's attachments would exceed its total.
    ProjectFull {
        name: String,
        limit_mb: u32,
    },
    TooManyFiles {
        limit: u32,
    },
    MessageTooLarge {
        limit_mb: u32,
    },
    /// The page already holds its maximum number of files.
    PageFull {
        limit: u32,
    },
    /// The page's files would exceed its total.
    PageTooLarge {
        limit_mb: u32,
    },
    /// An image that can't be decoded (or is absurdly large in pixels).
    BadImage {
        name: String,
        format: &'static str,
    },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::Denied { name, ext, by_project: false } => write!(
                f,
                "`{name}` was refused: {} (.{ext}) can't be attached. A project admin can allow the type in the project settings.",
                if is_script(ext) { "script files" } else { "executable files" }
            ),
            Refusal::Denied { name, ext, by_project: true } => write!(f, "`{name}` was refused: this project doesn't accept .{ext} files."),
            Refusal::NotAllowed { ext } if ext.is_empty() => write!(f, "This file type isn't accepted. Allowed types: {}.", allowed_summary()),
            Refusal::NotAllowed { ext } => write!(f, "`.{ext}` files aren't accepted. Allowed types: {}.", allowed_summary()),
            Refusal::ContentMismatch { name, expected } => write!(f, "`{name}` was refused: its content isn't {expected}."),
            Refusal::Empty { name } => write!(f, "`{name}` is empty."),
            Refusal::TooLarge { name, limit_mb } => write!(f, "`{name}` is larger than {limit_mb} MB, the limit per file."),
            Refusal::ProjectFull { name, limit_mb } => {
                write!(f, "`{name}` doesn't fit: the attachments of this project would exceed {limit_mb} MB. Delete some first.")
            }
            Refusal::TooManyFiles { limit } => write!(f, "At most {limit} files per message."),
            Refusal::MessageTooLarge { limit_mb } => write!(f, "The files of one message can't exceed {limit_mb} MB together."),
            Refusal::PageFull { limit } => write!(f, "This page already holds {limit} files, the limit per page."),
            Refusal::PageTooLarge { limit_mb } => write!(f, "The files of this page can't exceed {limit_mb} MB together."),
            Refusal::BadImage { name, format } => write!(f, "`{name}` was refused: it isn't a readable {format} image."),
        }
    }
}

impl Refusal {
    /// A size refusal (HTTP 413) rather than a type refusal (415).
    pub fn is_size(&self) -> bool {
        matches!(
            self,
            Refusal::TooLarge { .. }
                | Refusal::ProjectFull { .. }
                | Refusal::MessageTooLarge { .. }
                | Refusal::TooManyFiles { .. }
                | Refusal::PageFull { .. }
                | Refusal::PageTooLarge { .. }
        )
    }
}

fn is_script(ext: &str) -> bool {
    matches!(ext, "bat" | "cmd" | "ps1" | "psm1" | "psd1" | "vbs" | "vbe" | "jse" | "wsf" | "wsh" | "hta" | "reg" | "inf" | "scf")
}

fn allowed_summary() -> String {
    "documents (pdf, docx, xlsx, pptx, odt, ods, odp), text and data (txt, md, csv, tsv, json, yaml, xml, html, log, ...), source code, zip and images"
        .to_string()
}

/// A file name that is safe to store on Windows and elsewhere: the last path component, no
/// control or bidi characters, no reserved characters or device names, no trailing dots or
/// spaces, at most [`MAX_SAFE_NAME_CHARS`] characters (keeping the extension). Never empty,
/// `.` or `..`.
pub fn safe_file_name(original: &str) -> String {
    let last = original.rsplit(['/', '\\']).next().unwrap_or("");
    let mut s: String =
        last.chars().filter(|c| !is_hidden_char(*c)).map(|c| if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') { '_' } else { c }).collect();
    s = s.trim_start_matches(' ').trim_end_matches(['.', ' ']).to_string();
    if s.is_empty() || s == "." || s == ".." {
        return "file".to_string();
    }
    let stem = s.split('.').next().unwrap_or("").trim_end_matches(' ');
    if is_reserved_device(stem) {
        s.insert(0, '_');
    }
    if s.chars().count() > MAX_SAFE_NAME_CHARS {
        let ext = s.rsplit_once('.').map(|(_, e)| e).filter(|e| !e.is_empty() && e.chars().count() <= 16).map(|e| format!(".{e}")).unwrap_or_default();
        let keep = MAX_SAFE_NAME_CHARS - ext.chars().count();
        let head: String = s.chars().take(keep).collect();
        s = format!("{}{ext}", head.trim_end_matches(['.', ' ']));
    }
    s
}

/// The original name kept as metadata: control and bidi characters removed, at most
/// [`MAX_ORIGINAL_NAME_CHARS`] characters. Falls back to the safe name when nothing is left.
pub fn clean_original_name(original: &str) -> String {
    let s: String = original.chars().filter(|c| !is_hidden_char(*c)).take(MAX_ORIGINAL_NAME_CHARS).collect();
    let s = s.trim().to_string();
    if s.is_empty() {
        safe_file_name(original)
    } else {
        s
    }
}

/// Control characters (C0, DEL, C1) and bidi overrides/isolates, which make `cv<U+202E>fdp.exe`
/// look like a PDF.
fn is_hidden_char(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{061C}')
}

fn is_reserved_device(stem: &str) -> bool {
    let up = stem.to_uppercase();
    if matches!(up.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    let (Some(head), Some(last)) = (up.get(..3), up.chars().last()) else { return false };
    (head == "COM" || head == "LPT") && up.chars().count() == 4 && (last.is_ascii_digit() || matches!(last, '¹' | '²' | '³'))
}

/// The lowercase last extension of a (safe) name, `""` without one: `cv.pdf.exe` -> `exe`.
pub fn extension(safe_name: &str) -> String {
    match safe_name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => ext.to_lowercase(),
        _ => String::new(),
    }
}

/// The kind of a file with extension `ext` and content `bytes`, or why it is refused. The
/// project's deny list wins, then its allow list (which can override a built-in deny), then the
/// built-in deny list, then the built-in kinds. The extension and the content must both pass.
pub fn classify(name: &str, ext: &str, bytes: &[u8], settings: &AttachmentSettings) -> Result<FileKind, Refusal> {
    if bytes.is_empty() {
        return Err(Refusal::Empty { name: name.to_string() });
    }
    if settings.deny.iter().any(|d| d == ext) {
        return Err(Refusal::Denied { name: name.to_string(), ext: ext.to_string(), by_project: true });
    }
    let project_allows = !ext.is_empty() && settings.allow.iter().any(|a| a == ext);
    match builtin_kind(ext) {
        Some(kind) if !BUILTIN_DENY.contains(&ext) => check_content(name, kind, bytes),
        _ if project_allows => Ok(FileKind::Other),
        _ if BUILTIN_DENY.contains(&ext) => Err(Refusal::Denied { name: name.to_string(), ext: ext.to_string(), by_project: false }),
        _ => Err(Refusal::NotAllowed { ext: ext.to_string() }),
    }
}

/// The built-in kind of an extension (`None`: not on the built-in allow list).
pub fn builtin_kind(ext: &str) -> Option<FileKind> {
    if ext.is_empty() || TEXT_EXTENSIONS.contains(&ext) {
        Some(FileKind::Text)
    } else if ext == "pdf" {
        Some(FileKind::Pdf)
    } else if OFFICE_EXTENSIONS.contains(&ext) {
        Some(FileKind::Office)
    } else if ext == "zip" {
        Some(FileKind::Zip)
    } else if IMAGE_EXTENSIONS.contains(&ext) {
        Some(FileKind::Image)
    } else {
        None
    }
}

fn check_content(name: &str, kind: FileKind, bytes: &[u8]) -> Result<FileKind, Refusal> {
    let ok = match kind {
        FileKind::Pdf => memchr::memmem::find(&bytes[..bytes.len().min(1024)], b"%PDF-").is_some(),
        FileKind::Office => bytes.starts_with(b"PK\x03\x04"),
        FileKind::Zip => bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06"),
        FileKind::Image => crate::util::images::sniff_image(bytes).is_some(),
        FileKind::Text => is_text(bytes),
        FileKind::Other => true,
    };
    if ok {
        Ok(kind)
    } else {
        let expected = match kind {
            FileKind::Pdf => "a PDF",
            FileKind::Office => "an Office document",
            FileKind::Zip => "a zip archive",
            FileKind::Image => "a PNG, JPEG, GIF or WebP image",
            _ => "text",
        };
        Err(Refusal::ContentMismatch { name: name.to_string(), expected })
    }
}

/// Widest or tallest image accepted, in pixels, and the most memory its decoding may allocate.
const MAX_IMAGE_DIMENSION: u32 = 16384;
const MAX_IMAGE_ALLOC: u64 = 256 * 1024 * 1024;

/// Decode an image completely (and drop the pixels) to prove it is a real PNG, JPEG, GIF or WebP.
/// The format comes from the magic bytes, never from the extension or the client; limits refuse
/// a header that claims huge dimensions before anything is allocated.
pub fn validate_image(name: &str, bytes: &[u8]) -> Result<(), Refusal> {
    let sniffed = crate::util::images::sniff_image(bytes).map(|(_, ext)| ext);
    let (format, label) = match sniffed {
        Some("png") => (image::ImageFormat::Png, "PNG"),
        Some("jpg") => (image::ImageFormat::Jpeg, "JPEG"),
        Some("gif") => (image::ImageFormat::Gif, "GIF"),
        Some("webp") => (image::ImageFormat::WebP, "WebP"),
        _ => return Err(Refusal::BadImage { name: name.to_string(), format: "PNG, JPEG, GIF or WebP" }),
    };
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_IMAGE_ALLOC);
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    reader.limits(limits);
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| reader.decode())) {
        Ok(Ok(_)) => Ok(()),
        _ => Err(Refusal::BadImage { name: name.to_string(), format: label }),
    }
}

/// UTF-16 with a BOM, or valid UTF-8 (a BOM is allowed) without NUL bytes in the first 8 KB.
pub fn is_text(bytes: &[u8]) -> bool {
    if (bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF])) && bytes.len() % 2 == 0 {
        return true;
    }
    !bytes[..bytes.len().min(8192)].contains(&0) && std::str::from_utf8(bytes).is_ok()
}

/// The media type stored and served for a file (never what the client said).
pub fn media_type(ext: &str, kind: FileKind) -> String {
    let t = match (kind, ext) {
        (FileKind::Pdf, _) => "application/pdf",
        (FileKind::Office, "docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        (FileKind::Office, "xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        (FileKind::Office, "pptx") => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        (FileKind::Office, "odt") => "application/vnd.oasis.opendocument.text",
        (FileKind::Office, "ods") => "application/vnd.oasis.opendocument.spreadsheet",
        (FileKind::Office, "odp") => "application/vnd.oasis.opendocument.presentation",
        (FileKind::Zip, _) => "application/zip",
        (FileKind::Image, "png") => "image/png",
        (FileKind::Image, "gif") => "image/gif",
        (FileKind::Image, "webp") => "image/webp",
        (FileKind::Image, _) => "image/jpeg",
        (FileKind::Text, "md" | "markdown") => "text/markdown",
        (FileKind::Text, "csv") => "text/csv",
        (FileKind::Text, "tsv") => "text/tab-separated-values",
        (FileKind::Text, "json" | "jsonl") => "application/json",
        (FileKind::Text, "yaml" | "yml") => "application/yaml",
        (FileKind::Text, "xml") => "application/xml",
        (FileKind::Text, "html" | "htm") => "text/html",
        (FileKind::Text, _) => "text/plain",
        _ => "application/octet-stream",
    };
    t.to_string()
}
