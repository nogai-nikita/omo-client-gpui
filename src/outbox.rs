//! Messages that the engine hasn't confirmed, kept in case Vellkite quits.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result};
use serde_json::{Value, json};

use crate::{attachments, threads, transcript::Sent};

pub fn folder() -> Result<PathBuf> {
    Ok(threads::data_folder()?.join("unconfirmed"))
}

/// Replaces what is kept for a thread.
pub fn save(folder: &Path, thread: &str, messages: &[&Sent]) -> Result<()> {
    let file = file(folder, thread);
    if messages.is_empty() {
        return match fs::remove_file(file) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        };
    }
    let messages = messages.iter().map(|sent| {
        let images = sent.images.iter().map(|image| attachments::encode(image));
        json!({"id": sent.id, "text": sent.text, "at": sent.at,
            "later": sent.later, "images": images.collect::<Vec<_>>()})
    });
    threads::write_json(&file, &messages.collect())
}

pub fn load(folder: &Path, thread: &str) -> Result<Vec<Sent>> {
    let file = file(folder, thread);
    if !file.exists() {
        return Ok(Vec::new());
    }
    let messages: Value = serde_json::from_slice(&fs::read(&file)?)
        .with_context(|| format!("cannot read {}", file.display()))?;
    let messages = messages.as_array().into_iter().flatten();
    let messages = messages.filter_map(|message| {
        let images = message["images"].as_array().into_iter().flatten();
        Some(Sent {
            id: message["id"].as_str()?.into(),
            thread: Some(thread.into()),
            text: message["text"].as_str()?.into(),
            images: images.filter_map(attachments::decode).collect(),
            at: message["at"].as_i64().unwrap_or_default(),
            later: message["later"] == true,
        })
    });
    Ok(messages.collect())
}

fn file(folder: &Path, thread: &str) -> PathBuf {
    folder.join(format!("{thread}.json"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Image, ImageFormat};

    #[test]
    fn keeps_messages_with_images_until_they_are_confirmed() {
        let folder = std::env::temp_dir().join(format!("vellkite-outbox-{}", std::process::id()));
        let png = include_bytes!("../assets/logo.png").to_vec();
        let sent = Sent {
            id: "m".into(),
            thread: Some("t".into()),
            text: "Look".into(),
            images: vec![Image::from_bytes(ImageFormat::Png, png.clone()).into()],
            at: 7,
            later: true,
        };
        save(&folder, "t", &[&sent]).unwrap();
        let kept = load(&folder, "t").unwrap();
        save(&folder, "t", &[]).unwrap();
        save(&folder, "t", &[]).unwrap();
        let left = load(&folder, "t").unwrap().len();
        fs::remove_dir_all(&folder).unwrap();
        assert_eq!((kept.len(), left), (1, 0));
        assert_eq!((&*kept[0].id, &*kept[0].text, kept[0].at), ("m", "Look", 7));
        assert!(kept[0].later);
        assert_eq!(kept[0].images[0].bytes, png);
    }
}
