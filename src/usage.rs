//! How full a thread's context is, what the thread used, and what the accounts have left.

use chrono::{DateTime, Local};
use serde_json::Value;

use crate::transcript::{Compaction, Stats};

#[derive(Default)]
pub struct Usage {
    /// Keep the disclosure open across stats refreshes for this thread only.
    pub show_compaction: bool,
    stats: Value,
    /// The latest report of each subscription account.
    accounts: Vec<Value>,
}

/// How close a limit or the end of the context is.
#[derive(Debug, PartialEq)]
pub enum Level {
    Normal,
    High,
    Critical,
}

impl Level {
    pub fn of(percent: f64) -> Self {
        match percent {
            100.0.. => Self::Critical,
            65.0.. => Self::High,
            _ => Self::Normal,
        }
    }
}

/// Rounding must not suggest exhaustion while capacity remains.
pub fn percentage(percent: f64) -> String {
    if (99.5..100.).contains(&percent) {
        ">99%".into()
    } else {
        format!("{percent:.0}%")
    }
}

#[derive(Debug, PartialEq)]
pub struct Tokens {
    pub input: String,
    pub cached: Option<String>,
    pub output: String,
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
        Level::of(self.percent().unwrap_or_default())
    }

    pub fn context_tokens(&self) -> Option<String> {
        let context = &self.stats["contextUsage"];
        let window = count(context["contextWindow"].as_u64()?);
        Some(match context["tokens"].as_u64() {
            Some(tokens) => format!("{} of {window} tokens", count(tokens)),
            None => format!("{window} token window · usage unknown"),
        })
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
                format!(
                    "{} / {} ({})",
                    count(tokens),
                    count(window),
                    percentage(percent)
                )
            }
            _ => format!("? / {}", count(window)),
        }
    }

    /// Cumulative tokens, distinct from the current context window.
    pub fn totals(&self) -> Option<Tokens> {
        let tokens = |key: &str| self.stats["tokens"][key].as_u64().unwrap_or_default();
        let input = tokens("input") + tokens("cacheRead") + tokens("cacheWrite");
        let output = tokens("output");
        if input == 0 && output == 0 {
            return None;
        }
        Some(Tokens {
            input: count(input),
            cached: (input > 0).then(|| format!("{}% cached", tokens("cacheRead") * 100 / input)),
            output: count(output),
        })
    }

    pub fn api_estimate(&self) -> Option<String> {
        let cost = self.stats["cost"].as_f64()?;
        Some(format!("${cost:.2}"))
    }

    pub fn failed_requests(&self) -> u64 {
        self.stats["failures"]["erroredRequests"]
            .as_u64()
            .unwrap_or_default()
    }

    /// The limits of a provider's accounts.
    pub fn limits(&self, provider: &str) -> Vec<Limit> {
        let accounts = self.accounts.iter();
        let mut limits: Vec<_> = accounts
            .filter(|account| account["provider"] == provider)
            .flat_map(|account| account["windows"].as_array().into_iter().flatten())
            .filter_map(|window| {
                let resets = window["resetsAt"].as_str();
                let resets = resets.and_then(|time| time.parse::<DateTime<Local>>().ok());
                Some(Limit {
                    label: window["label"].as_str().unwrap_or_default().into(),
                    percent: window["usedPercent"].as_f64()?,
                    resets: resets.map(|time| time.format("%a %H:%M").to_string()),
                })
            })
            .collect();
        limits.sort_by(|a, b| a.label.cmp(&b.label));
        limits
    }
}

/// How much of a subscription is used.
#[derive(Debug, PartialEq)]
pub struct Limit {
    /// The time that the limit covers, such as `5h`.
    pub label: String,
    pub percent: f64,
    pub resets: Option<String>,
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
    fn only_exhausted_limits_are_critical() {
        assert_eq!(Level::of(60.), Level::Normal);
        assert_eq!(Level::of(85.), Level::High);
        assert_eq!(Level::of(99.9), Level::High);
        assert_eq!(percentage(99.9), ">99%");
        assert_eq!(Level::of(100.), Level::Critical);
        assert_eq!(Level::of(101.), Level::Critical);
    }

    #[test]
    fn shows_failures_without_tokens_or_an_estimate() {
        let mut usage = Usage::default();
        usage.set_stats(&json!({"failures": {"erroredRequests": 2}}));
        assert_eq!(usage.failed_requests(), 2);
        assert_eq!(usage.totals(), None);
        assert_eq!(usage.api_estimate(), None);
    }

    #[test]
    fn distinguishes_context_from_cumulative_counts_and_api_estimate() {
        let mut usage = Usage::default();
        usage.set_stats(&json!({
            "contextUsage": {"tokens": 500, "contextWindow": 1000},
            "tokens": {"input": 1000, "cacheRead": 2000, "cacheWrite": 1000, "output": 200},
            "cost": 1.234
        }));
        assert_eq!(usage.context_tokens().as_deref(), Some("500 of 1K tokens"));
        assert_eq!(usage.api_estimate().as_deref(), Some("$1.23"));
        assert_eq!(
            usage.totals(),
            Some(Tokens {
                input: "4K".into(),
                cached: Some("50% cached".into()),
                output: "200".into(),
            })
        );
    }

    #[test]
    fn missing_limits_are_not_zero_usage() {
        let mut usage = Usage::default();
        usage.set_accounts(&json!([{"provider":"p", "windows":[{"usedPercent":null}]}]));
        assert!(usage.limits("p").is_empty());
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
        let limit = |percent: f64| Limit {
            label: "5h".into(),
            percent,
            resets: None,
        };
        assert_eq!(usage.limits("anthropic-subscription"), [limit(8.)]);
        assert_eq!(usage.limits("chatgpt-subscription"), [limit(13.)]);
    }
}
