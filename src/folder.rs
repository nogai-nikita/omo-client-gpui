//! The state of the folder that a thread works in.

use std::path::Path;

use anyhow::{Context as _, Result, ensure};

use crate::bundle;

/// What git calls a folder without files. It stands for the last commit if there is none.
const NOTHING: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// How many new files a diff includes, and how many bytes each may have.
const MAX_NEW: usize = 200;
const MAX_BYTES: u64 = 1024 * 1024;

/// A diff that looks the same whatever the user's settings are, and runs no program that
/// the project or the settings name.
const DIFF: [&str; 8] = [
    "-c",
    "diff.noprefix=false",
    "-c",
    "diff.mnemonicPrefix=false",
    "diff",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
];

/// What git says about a folder.
#[derive(Debug, PartialEq)]
pub struct Git {
    pub branch: String,
    /// How many files differ from the last commit.
    pub changed: usize,
}

/// None if the folder isn't in a git repository.
pub fn git(folder: &Path) -> Option<Git> {
    let output = bundle::command("git")
        // The agent may use git at the same time, so this must not take its lock.
        .args([
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "--branch",
        ])
        .current_dir(folder)
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    Some(parse(&String::from_utf8_lossy(&output.stdout)))
}

/// All changes since the last commit as one diff, and how many new files it leaves out,
/// because they are too large or too many. This blocks.
pub fn changes(folder: &Path) -> Result<(String, usize)> {
    let root = ask(folder, &["rev-parse", "--show-toplevel"], 0)?;
    let root = Path::new(root.trim_end_matches(['\r', '\n']));
    let has_commit = ask(root, &["rev-parse", "--verify", "--quiet", "HEAD"], 0).is_ok();
    let base = if has_commit { "HEAD" } else { NOTHING };
    let mut text = ask(root, &[&DIFF[..], &[base, "--"]].concat(), 0)?;
    let new = ask(
        root,
        &["ls-files", "--others", "--exclude-standard", "-z"],
        0,
    )?;
    let (mut shown, mut left_out) = (0, 0);
    for file in new.split('\0').filter(|file| !file.is_empty()) {
        let size = root
            .join(file)
            .symlink_metadata()
            .map_or(0, |file| file.len());
        if shown == MAX_NEW || size > MAX_BYTES {
            left_out += 1;
            continue;
        }
        // With --no-index, git ends with 1 if there is a difference.
        text += &ask(
            root,
            &[&DIFF[..], &["--no-index", "--", "/dev/null", file]].concat(),
            1,
        )?;
        shown += 1;
    }
    Ok((text, left_out))
}

/// Runs git, which may end with a code up to `most`.
fn ask(folder: &Path, args: &[&str], most: i32) -> Result<String> {
    let output = bundle::command("git")
        .arg("--no-optional-locks")
        .args(args)
        .current_dir(folder)
        .output()
        .context("could not start git")?;
    let ended = output.status.code().is_some_and(|code| code <= most);
    let stderr = String::from_utf8_lossy(&output.stderr);
    ensure!(ended, "git: {}", stderr.trim());
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn parse(status: &str) -> Git {
    let branch = status
        .lines()
        .find_map(|line| line.strip_prefix("# branch.head "));
    Git {
        branch: branch.unwrap_or_default().into(),
        changed: status.lines().filter(|line| !line.starts_with('#')).count(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_edited_and_new_files_in_one_diff() {
        let folder = std::env::temp_dir().join(format!("vellkite-git-{}", std::process::id()));
        let inner = folder.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        let git = |args: &[&str]| ask(&folder, args, 0).unwrap();
        git(&["init", "--quiet"]);
        git(&["config", "diff.noprefix", "true"]);
        std::fs::write(folder.join("a.txt"), "one\n").unwrap();
        // Before the first commit, every file is new.
        assert!(changes(&folder).unwrap().0.contains("+one"));
        git(&["add", "."]);
        let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
        git(&[&who[..], &["commit", "--quiet", "--message", "one"]].concat());
        assert_eq!(changes(&folder).unwrap(), (String::new(), 0));
        std::fs::write(folder.join("a.txt"), "two\n").unwrap();
        std::fs::write(inner.join("b c.txt"), "new\n").unwrap();
        let large = vec![b'x'; MAX_BYTES as usize + 1];
        std::fs::write(folder.join("large.txt"), large).unwrap();
        // A thread can work in a part of the repository.
        let (text, left_out) = changes(&inner).unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(left_out, 1);
        for line in ["--- a/a.txt", "-one", "+two", "+++ b/inner/b c.txt", "+new"] {
            assert!(text.contains(line), "{line} is not in {text}");
        }
        assert!(!text.contains("large.txt"));
    }

    #[test]
    fn reads_the_branch_and_counts_changed_files() {
        let status = "# branch.oid 1a2b\n# branch.head main\n1 .M N... 100644 100644 100644 a b src/a.rs\n? new.rs\n";
        let expected = Git {
            branch: "main".into(),
            changed: 2,
        };
        assert_eq!(parse(status), expected);
    }
}
