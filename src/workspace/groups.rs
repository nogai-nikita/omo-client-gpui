use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Local, NaiveDate};

use super::{Fold, Row, ThreadInfo};

fn date_group(active: i64, today: NaiveDate) -> &'static str {
    let Some(time) = DateTime::from_timestamp(active, 0).filter(|_| active > 0) else {
        return "Older";
    };
    match (today - time.with_timezone(&Local).date_naive()).num_days() {
        ..=0 => "Today",
        1 => "Yesterday",
        2..=7 => "Previous 7 days",
        8..=30 => "Previous 30 days",
        _ => "Older",
    }
}

pub(super) fn relative_time(active: i64, now: i64) -> String {
    if active <= 0 {
        return String::new();
    }
    match now.saturating_sub(active) {
        ..=59 => "Now".into(),
        n @ 60..=3599 => format!("{}m", n / 60),
        n @ 3600..=86399 => format!("{}h", n / 3600),
        n @ 86400..=2591999 => format!("{}d", n / 86400),
        n @ 2592000..=31535999 => format!("{}mo", n / 2592000),
        n => format!("{}y", n / 31536000),
    }
}

/// Input is newest first. Preserve that order both within groups and between
/// projects, keeping pinned threads above them, and completed and archived ones below.
/// Threads that wait for your answer are above all others.
pub(super) fn rows(
    threads: &[ThreadInfo],
    by_project: bool,
    shown: &HashSet<Fold>,
    asks: impl Fn(&ThreadInfo) -> bool,
) -> Vec<Row> {
    let today = Local::now().date_naive();
    let (asking, threads): (Vec<_>, Vec<_>) = threads.iter().partition(|thread| asks(thread));
    let mut rows = Vec::new();
    if !asking.is_empty() {
        rows.push(Row::Heading("Needs you".into()));
    }
    let asking = asking.into_iter();
    rows.extend(asking.map(|thread| Row::Thread(thread.clone().into(), None)));
    let mut pinned = false;
    let mut groups = Vec::new();
    let mut indices = HashMap::new();
    let (mut done, mut archived) = (Vec::new(), Vec::new());
    for thread in threads {
        if thread.archived {
            archived.push(thread);
        } else if thread.done {
            done.push(thread);
        } else if thread.pinned {
            if !std::mem::replace(&mut pinned, true) {
                rows.push(Row::Heading("Pinned".into()));
            }
            rows.push(Row::Thread(thread.clone().into(), None));
        } else {
            let label = if by_project {
                thread.project.as_str()
            } else {
                date_group(thread.active, today)
            };
            let index = *indices.entry(label).or_insert_with(|| {
                groups.push((label, Vec::new()));
                groups.len() - 1
            });
            groups[index]
                .1
                .push(Row::Thread(thread.clone().into(), None));
        }
    }
    for (label, group) in groups {
        rows.push(Row::Heading(label.to_owned()));
        rows.extend(group);
    }
    for (fold, threads) in [(Fold::Done, done), (Fold::Archived, archived)] {
        if threads.is_empty() {
            continue;
        }
        rows.push(Row::Fold(fold, threads.len()));
        if shown.contains(&fold) {
            let threads = threads.into_iter();
            rows.extend(threads.map(|t| Row::Thread(t.clone().into(), None)));
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_times_and_local_calendar_boundaries() {
        let today = Local::now().date_naive();
        let time = |days| {
            (today - chrono::Duration::days(days))
                .and_hms_opt(12, 0, 0)
                .unwrap()
                .and_local_timezone(Local)
                .unwrap()
                .timestamp()
        };
        assert_eq!(date_group(time(0), today), "Today");
        assert_eq!(date_group(time(1), today), "Yesterday");
        assert_eq!(date_group(time(7), today), "Previous 7 days");
        assert_eq!(date_group(time(8), today), "Previous 30 days");
        assert_eq!(date_group(time(31), today), "Older");
        assert_eq!(relative_time(0, 1000), "");
        assert_eq!(relative_time(1001, 1000), "Now");
        assert_eq!(relative_time(100, 1540), "24m");
        assert_eq!(relative_time(100, 3700), "1h");
        assert_eq!(relative_time(100, 86500), "1d");
    }
}
