//! Texts that you saved to use in other messages.

use std::{fs, path::Path};

use anyhow::{Context as _, Result};
use serde_json::json;

use crate::threads;

const FILE: &str = "prompts.json";

pub fn all() -> Result<Vec<String>> {
    read(&threads::data_folder()?.join(FILE))
}

pub fn save(text: &str) -> Result<()> {
    change(&threads::data_folder()?.join(FILE), text, true)
}

pub fn remove(text: &str) -> Result<()> {
    change(&threads::data_folder()?.join(FILE), text, false)
}

fn read(path: &Path) -> Result<Vec<String>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    serde_json::from_slice(&fs::read(path)?)
        .with_context(|| format!("cannot read {}", path.display()))
}

fn change(path: &Path, text: &str, keep: bool) -> Result<()> {
    let mut prompts = read(path)?;
    prompts.retain(|prompt| prompt != text);
    if keep {
        prompts.push(text.into());
    }
    threads::write_json(path, &json!(prompts))
}

/// A prompt as one line of a menu.
pub fn title(prompt: &str) -> String {
    let line = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(60) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

/// The prompt as it continues the text before it.
pub fn continuing(before: &str, prompt: &str) -> String {
    let apart = before.is_empty() || before.ends_with(char::is_whitespace);
    format!("{}{prompt}", if apart { "" } else { " " })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_each_prompt_once_and_removes_it() {
        let folder = std::env::temp_dir().join(format!("omo-prompts-{}", std::process::id()));
        let path = folder.join(FILE);
        for text in ["a", "b", "a"] {
            change(&path, text, true).unwrap();
        }
        assert_eq!(read(&path).unwrap(), ["b", "a"]);
        change(&path, "b", false).unwrap();
        assert_eq!(read(&path).unwrap(), ["a"]);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn fits_a_menu_and_a_sentence() {
        assert_eq!(title("Be honest,\n  please"), "Be honest, please");
        assert_eq!(title(&"é".repeat(70)).chars().count(), 61);
        assert_eq!(continuing("Check it.", "Be honest"), " Be honest");
        assert_eq!(continuing("Check it. ", "Be honest"), "Be honest");
    }
}
