//! Skills and commands to pick from while typing a message.

use serde_json::Value;

/// These do something only in the terminal version of omo.
const TERMINAL_ONLY: [&str; 6] = ["tui", "redraw", "keybindings", "history", "answer", "help"];

/// The engine leaves these to its clients.
const OWN: [(&str, &str); 6] = [
    (
        "/compact",
        "Compact the thread. You can add what the summary should keep.",
    ),
    ("/login", "Manage accounts and API keys"),
    ("/model", "Switch the model of this thread"),
    (
        "/thinking",
        "Change how much the model thinks in this thread",
    ),
    (
        "/tree",
        "Go back to an earlier branch of this thread, from before you changed a message",
    ),
    (
        "/trust",
        "Choose whether omo loads the skills and settings of this project",
    ),
];

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// What the message says, such as `$git` or `/goal`.
    pub text: String,
    pub description: String,
}

/// Commands of the engine that Vellkite has buttons or a dialog for.
const SUPPORTED: [&str; 2] = ["/goal", "/mcp"];

/// Reads the engine's list. The commands that do something in Vellkite come first, and
/// each part is in alphabetical order.
pub fn entries(commands: &Value) -> Vec<Entry> {
    let commands = commands.as_array().into_iter().flatten();
    let entry = |command: &Value| {
        let name = command["name"].as_str()?;
        let text = match name.strip_prefix("skill:") {
            Some(skill) => format!("${skill}"),
            None if TERMINAL_ONLY.contains(&name) => return None,
            None => format!("/{name}"),
        };
        let description = command["description"].as_str().unwrap_or_default();
        Some(Entry {
            text,
            description: description.lines().next().unwrap_or_default().into(),
        })
    };
    let own = OWN.map(|(text, description)| Entry {
        text: text.into(),
        description: description.into(),
    });
    let mut entries: Vec<_> = commands.filter_map(entry).chain(own).collect();
    let ours = |text: &str| SUPPORTED.contains(&text) || OWN.iter().any(|(own, _)| *own == text);
    entries.sort_by(|a, b| (!ours(&a.text), &a.text).cmp(&(!ours(&b.text), &b.text)));
    entries
}

/// The word being typed, if it can become a skill or command. A skill can stand
/// anywhere in a message. A command must be its start.
fn word(typed: &str) -> Option<&str> {
    let start = typed.rfind(char::is_whitespace).map_or(0, |at| {
        at + typed[at..].chars().next().map_or(0, char::len_utf8)
    });
    let word = &typed[start..];
    (word.starts_with('$') || start == 0 && word.starts_with('/')).then_some(word)
}

/// What the typed text can become. Names that start with it come first.
pub fn matches(entries: &[Entry], typed: &str) -> Vec<Entry> {
    let Some(word) = word(typed) else {
        return Vec::new();
    };
    // Nothing is left to pick, so Enter sends the message.
    if entries.iter().any(|entry| entry.text == word) {
        return Vec::new();
    }
    // `$` finds skills, and `/` finds commands.
    let (mark, query) = word.split_at(1);
    let query = query.to_lowercase();
    let fits = |entry: &&Entry| entry.text.starts_with(mark) && entry.text[1..].contains(&query);
    let mut found: Vec<_> = entries.iter().filter(fits).cloned().collect();
    found.sort_by_key(|entry| !entry.text[1..].starts_with(&query));
    found
}

/// The typed text with the picked entry in place of its last word.
pub fn complete(typed: &str, entry: &Entry) -> String {
    let kept = typed.len() - word(typed).map_or(0, str::len);
    format!("{}{} ", &typed[..kept], entry.text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_and_completes_skills_and_commands() {
        let entries = entries(&json!([
            {"name": "goal", "description": "Set a goal"}, {"name": "tui"}, {"name": "diff"},
            {"name": "skill:ulw-plan"}, {"name": "skill:git"}, {"name": "skill:github"},
        ]));
        let find = |typed: &str| -> Vec<String> {
            let found = matches(&entries, typed).into_iter();
            found.map(|entry| entry.text).collect()
        };
        assert_eq!(
            find("/"),
            [
                "/compact",
                "/goal",
                "/login",
                "/model",
                "/thinking",
                "/tree",
                "/trust",
                "/diff"
            ]
        );
        assert_eq!(find("$"), ["$git", "$github", "$ulw-plan"]);
        assert_eq!(find("use $plan"), ["$ulw-plan"]);
        assert_eq!(find("/GO"), ["/goal"]);
        assert_eq!(find("/ulw"), Vec::<String>::new());
        for typed in [
            "$git",
            "and /goal",
            "/Users/work",
            "costs $5",
            "$git now",
            "",
        ] {
            assert_eq!(find(typed), Vec::<String>::new(), "{typed}");
        }
        let git = entries.iter().find(|entry| entry.text == "$git").unwrap();
        assert_eq!(complete("use\n$gi", git), "use\n$git ");
    }
}
