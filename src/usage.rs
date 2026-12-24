//! How full a thread's context is, what the thread used, and what the accounts have left.

use chrono::{DateTime, Local};
use serde_json::Value;

use crate::transcript::{Compaction, Stats};

#[derive(Default)]
pub struct Usage {
    stats: Value,
    /// The latest report of each subscription account.
    accounts: Vec<Value>,
}

/// How urgent it is to compact.
#[derive(Debug, PartialEq)]
pub enum Level {
    Normal,
    High,
    Critical,
}

impl Usage {
    pub fn set_stats(&mut self, stats: &Value) {
        self.stats = stats.clone();
    }

    pub fn set_accounts(&mut self, accounts: &Value) {
        self.accounts = accounts.as_array().cloned().unwrap_or_default();
    }

    pub fn update_account(&mut self, report: &Value) {
        let same = |known: &Value| {
            known["provider"] == report["provider"] && known["account"] == report["account"]
        };
        self.accounts.retain(|known| !same(known));
        self.accounts.push(report.clone());
    }

    pub fn percent(&self) -> Option<f64> {
        self.stats["contextUsage"]["percent"].as_f64()
    }

    pub fn level(&self) -> Level {
        match self.percent() {
            Some(percent) if percent >= 85. => Level::Critical,
            Some(percent) if percent >= 65. => Level::High,
            _ => Level::Normal,
        }
    }

    /// The context size, such as `553K / 1M (55%)`. The size is unknown between a
    /// compaction and the next reply.
    pub fn context(&self) -> String {
        let context = &self.stats["contextUsage"];
        let Some(window) = context["contextWindow"].as_u64() else {
            return "Context".into();
        };
        match (context["tokens"].as_u64(), self.percent()) {
            (Some(tokens), Some(percent)) => {
                format!("{} / {} ({percent:.0}%)", count(tokens), count(window))
            }
            _ => format!("? / {}", count(window)),
        }
    }

    /// Totals of the thread.
    pub fn totals(&self) -> Option<String> {
        let tokens = |key: &str| self.stats["tokens"][key].as_u64().unwrap_or_default();
        let input = tokens("input") + tokens("cacheRead") + tokens("cacheWrite");
        if input == 0 {
            return None;
        }
        let failed = self.stats["failures"]["erroredRequests"]
            .as_u64()
            .unwrap_or_default();
        let mut parts = vec![
            format!(
                "{} in ({}% cached)",
                count(input),
                tokens("cacheRead") * 100 / input
            ),
            format!("{} out", count(tokens("output"))),
            format!(
                "${:.2} at API prices",
                self.stats["cost"].as_f64().unwrap_or_default()
            ),
        ];
        if failed > 0 {
            parts.push(format!("{failed} failed requests"));
        }
        Some(parts.join(" · "))
    }

    /// One line for each limit of each account.
    pub fn limits(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for account in &self.accounts {
            let provider = account["provider"].as_str().unwrap_or_default();
            let name = provider_name(provider);
            for window in account["windows"].as_array().into_iter().flatten() {
                let label = window["label"].as_str().unwrap_or_default();
                let used = window["usedPercent"].as_f64().unwrap_or_default();
                let mut line = format!("{name} {label}: {used:.0}% used");
                let resets = window["resetsAt"].as_str();
                if let Some(time) = resets.and_then(|time| time.parse::<DateTime<Local>>().ok()) {
                    line.push_str(&time.format(", resets %a %H:%M").to_string());
                }
                lines.push(line);
            }
        }
        lines.sort();
        lines
    }
}

pub fn provider_name(provider: &str) -> &str {
    match provider {
        "anthropic-subscription" => "Claude",
        "chatgpt-subscription" => "ChatGPT",
        other => other,
    }
}

/// A token count, such as `553K`.
fn count(tokens: u64) -> String {
    let short = |value: f64, unit: &str| {
        let digits = usize::from(value < 9.95);
        let text = format!("{value:.digits$}");
        format!("{}{unit}", text.strip_suffix(".0").unwrap_or(&text))
    };
    match tokens {
        0..1000 => tokens.to_string(),
        1000..999_500 => short(tokens as f64 / 1e3, "K"),
        _ => short(tokens as f64 / 1e6, "M"),
    }
}

pub fn turn_line(stats: &Stats) -> String {
    let seconds = (stats.duration_ms + 500) / 1000;
    let time = match seconds {
        0..60 => format!("{seconds} s"),
        _ => format!("{} min {} s", seconds / 60, seconds % 60),
    };
    let mut parts = vec![
        time,
        format!(
            "{} in ({}% cached)",
            count(stats.input),
            stats.cached * 100 / stats.input.max(1)
        ),
        format!("{} out", count(stats.output)),
    ];
    // A short reply is mostly waiting, which says nothing about speed.
    if stats.output >= 100 && stats.replying_ms > 0 {
        parts.push(format!(
            "{} tokens/s",
            stats.output as i64 * 1000 / stats.replying_ms
        ));
    }
    parts.join(" · ")
}

pub fn compaction_line(compaction: &Compaction) -> String {
    let before = count(compaction.before);
    let size = match compaction.after {
        Some(after) if compaction.estimated => format!("{before} → about {} tokens", count(after)),
        Some(after) => format!("{before} → {} tokens", count(after)),
        None => format!("from {before} tokens"),
    };
    if compaction.lost {
        format!(
            "Context compacted, {size}, but the summary failed. The agent no longer knows what \
             the older messages said, so repeat anything that still matters."
        )
    } else {
        format!("Context compacted, {size}.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shortens_counts() {
        let counts = [
            999, 1000, 9_949, 51_111, 553_000, 999_999, 1_000_000, 1_639_760,
        ];
        let expected = ["999", "1K", "9.9K", "51K", "553K", "1M", "1M", "1.6M"];
        assert_eq!(counts.map(count), expected);
    }

    #[test]
    fn shows_how_full_the_context_is() {
        let mut usage = Usage::default();
        usage.set_stats(&json!({"contextUsage": {"tokens": 700_000, "contextWindow": 1_000_000, "percent": 70.0}}));
        assert_eq!(
            (usage.context(), usage.level()),
            ("700K / 1M (70%)".into(), Level::High)
        );
        usage.set_stats(
            &json!({"contextUsage": {"tokens": null, "contextWindow": 1_000_000, "percent": null}}),
        );
        assert_eq!(
            (usage.context(), usage.level()),
            ("? / 1M".into(), Level::Normal)
        );
    }

    #[test]
    fn keeps_the_latest_report_of_each_account() {
        let report = |provider: &str, used: u64| {
            json!({"provider": provider, "account": "default",
            "windows": [{"label": "5h", "usedPercent": used}]})
        };
        let mut usage = Usage::default();
        usage.set_accounts(&json!([
            report("anthropic-subscription", 7),
            report("chatgpt-subscription", 13)
        ]));
        usage.update_account(&report("anthropic-subscription", 8));
        assert_eq!(
            usage.limits(),
            ["ChatGPT 5h: 13% used", "Claude 5h: 8% used"]
        );
    }
}
