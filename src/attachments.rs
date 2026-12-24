//! Images and files attached to messages.

use std::{
    fs,
    io::Read as _,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context as _, Result};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use gpui_kit::{ClipboardEntry, ClipboardItem, Image, ImageFormat};
use serde_json::{Value, json};

/// The engine takes 16 MiB of JSON per message, and base64 adds a third.
pub const MAX_BYTES: usize = 11 * 1024 * 1024;

pub enum Attachment {
    Image(Arc<Image>),
    /// Any other file. The message names its path, and the agent reads it from there.
    File(PathBuf),
}

pub fn read(path: &Path) -> Attachment {
    match read_image(path) {
        Some(image) => Attachment::Image(image),
        None => Attachment::File(path.into()),
    }
}

/// None also if the image is too large to send, or can't be read here.
fn read_image(path: &Path) -> Option<Arc<Image>> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
        return None;
    }
    let mut file = fs::File::open(path).ok()?.take(MAX_BYTES as u64 + 1);
    let mut header = [0; 12];
    let len = header.len().min(meta.len() as usize);
    file.read_exact(&mut header[..len]).ok()?;
    let format = format_of(&header[..len])?;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    bytes.extend_from_slice(&header[..len]);
    file.read_to_end(&mut bytes).ok()?;
    (bytes.len() <= MAX_BYTES).then(|| Arc::new(Image::from_bytes(format, bytes)))
}

/// A path as it stands in a message.
pub fn mention(path: &Path) -> String {
    let path = path.display().to_string();
    if path.contains(char::is_whitespace) {
        format!("\"{path}\"")
    } else {
        path
    }
}

/// Images and files in a paste. None means that the paste is text.
pub fn from_clipboard(item: &ClipboardItem) -> Option<Vec<Result<Attachment>>> {
    let mut images = Vec::new();
    let mut has_text = false;
    for entry in item.entries() {
        match entry {
            ClipboardEntry::ExternalPaths(paths) => {
                return Some(
                    paths
                        .paths()
                        .iter()
                        .cloned()
                        .map(|path| Ok(Attachment::File(path)))
                        .collect(),
                );
            }
            ClipboardEntry::Image(image) => images.push(
                format_of(&image.bytes)
                    .map(|_| Attachment::Image(Arc::new(image.clone())))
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
    fn names_the_path_of_a_file_that_is_no_image() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        assert!(matches!(read(&path), Attachment::File(file) if file == path));
        assert_eq!(mention(Path::new("/a/my plan.docx")), "\"/a/my plan.docx\"");
        assert_eq!(mention(Path::new("/a/plan.md")), "/a/plan.md");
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
