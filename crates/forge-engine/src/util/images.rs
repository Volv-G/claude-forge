//! Chat and answer images: limits, type sniffing and the strict file and label names.

/// Largest image accepted for a chat message (Claude's own limit is ~5 MB).
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;

/// The media type of an image, from its leading bytes (uploads aren't trusted
/// to label themselves). Returns the media type and the file extension.
pub fn sniff_image(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("image/png", "png"))
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(("image/jpeg", "jpg"))
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(("image/gif", "gif"))
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(("image/webp", "webp"))
    } else {
        None
    }
}

/// `<uuid>.<png|jpg|gif|webp>` (the only file names served or attached).
pub fn valid_image_file(name: &str) -> Option<&'static str> {
    let (stem, ext) = name.rsplit_once('.')?;
    let media = match ext {
        "png" => "image/png",
        "jpg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return None,
    };
    uuid::Uuid::parse_str(stem).ok().filter(|u| u.hyphenated().to_string() == stem)?;
    Some(media)
}

/// `image-<n>` with n >= 1.
pub fn valid_image_label(label: &str) -> bool {
    label.strip_prefix("image-").is_some_and(|n| !n.is_empty() && n.len() <= 4 && n.bytes().all(|b| b.is_ascii_digit()) && !n.starts_with('0'))
}
