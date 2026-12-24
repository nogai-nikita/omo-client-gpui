//! Images attached to messages.

use std::{fs, path::Path, sync::Arc};

use anyhow::{Context as _, Result, ensure};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use gpui_kit::{ClipboardEntry, ClipboardItem, Image, ImageFormat};
use serde_json::{Value, json};

/// The engine takes 16 MiB of JSON per message, and base64 adds a third.
pub const MAX_BYTES: usize = 11 * 1024 * 1024;

pub fn read(path: &Path) -> Result<Arc<Image>> {
    let name = path.file_name().unwrap_or_default().display();
    let size = fs::metadata(path)
        .with_context(|| format!("Could not read {name}"))?
        .len();
    ensure!(size <= MAX_BYTES as u64, "{name} is larger than 11 MB");
    let bytes = fs::read(path).with_context(|| format!("Could not read {name}"))?;
    let format = format_of(&bytes)
        .with_context(|| format!("{name} is not a PNG, JPEG, GIF, or WebP image"))?;
    Ok(Arc::new(Image::from_bytes(format, bytes)))
}

/// Images in a paste. None means that the paste is text.
pub fn from_clipboard(item: &ClipboardItem) -> Option<Vec<Result<Arc<Image>>>> {
    let mut images = Vec::new();
    let mut has_text = false;
    for entry in item.entries() {
        match entry {
            ClipboardEntry::ExternalPaths(paths) => {
                return Some(paths.paths().iter().map(|path| read(path)).collect());
            }
            ClipboardEntry::Image(image) => images.push(
                format_of(&image.bytes)
                    .map(|_| Arc::new(image.clone()))
                    .context("The pasted image is not a PNG, JPEG, GIF, or WebP image"),
            ),
            ClipboardEntry::String(_) => has_text = true,
        }
    }
    (!has_text && !images.is_empty()).then_some(images)
}

pub fn encode(image: &Image) -> Value {
    json!({
        "type": "image",
        "data": BASE64_STANDARD.encode(&image.bytes),
        "mimeType": image.format.mime_type(),
    })
}

pub fn decode(block: &Value) -> Option<Arc<Image>> {
    let bytes = BASE64_STANDARD.decode(block["data"].as_str()?).ok()?;
    Some(Arc::new(Image::from_bytes(format_of(&bytes)?, bytes)))
}

/// The formats that models accept, told apart by content because names can lie.
fn format_of(bytes: &[u8]) -> Option<ImageFormat> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some(ImageFormat::Png),
        [0xff, 0xd8, 0xff, ..] => Some(ImageFormat::Jpeg),
        [b'G', b'I', b'F', b'8', ..] => Some(ImageFormat::Gif),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some(ImageFormat::Webp),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_an_image_through_a_message() {
        let image = Image::from_bytes(ImageFormat::Png, b"\x89PNG data".to_vec());
        assert_eq!(decode(&encode(&image)).as_deref(), Some(&image));
    }

    #[test]
    fn pasted_text_wins_over_a_picture_of_it() {
        let image = Image::from_bytes(ImageFormat::Png, b"\x89PNG data".to_vec());
        let mut item = ClipboardItem::new_image(&image);
        assert_eq!(from_clipboard(&item).map(|images| images.len()), Some(1));
        item.entries
            .extend(ClipboardItem::new_string("text".into()).into_entries());
        assert!(from_clipboard(&item).is_none());
    }
}
