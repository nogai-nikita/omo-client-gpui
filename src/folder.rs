//! The state of the folder that a thread works in.

use std::path::Path;

use crate::bundle;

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
    fn reads_the_branch_and_counts_changed_files() {
        let status = "# branch.oid 1a2b\n# branch.head main\n1 .M N... 100644 100644 100644 a b src/a.rs\n? new.rs\n";
        let expected = Git {
            branch: "main".into(),
            changed: 2,
        };
        assert_eq!(parse(status), expected);
    }
}
