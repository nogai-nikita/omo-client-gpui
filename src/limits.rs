//! What is used of the subscriptions, and whether it lasts until the next reset.

use std::collections::HashMap;

use chrono::{DateTime, Local, TimeDelta};
use gpui_kit::Global;
use serde_json::Value;

use crate::usage::{self, Level};

const HOUR: i64 = 60;
const DAY: i64 = 24 * HOUR;

/// From here, a limit that is used faster than time passes counts as running short.
/// Before, a single long turn would be enough for a warning.
const PACE_COUNTS: f64 = 50.;
/// From here, it counts as running short in any case.
const NEARLY_USED: f64 = 90.;

pub struct Account {
    pub name: String,
    pub limits: Vec<Limit>,
    /// Why the engine's last look failed. The limits are older then.
    pub error: Option<String>,
}

#[derive(Debug)]
pub struct Limit {
    id: String,
    /// Such as `5h` or `7d fable`.
    label: String,
    /// How long it counts until it starts again.
    minutes: Option<i64>,
    pub percent: f64,
    resets: Option<DateTime<Local>>,
}

/// The limits of a provider's accounts, the shortest first.
pub fn accounts(reports: &[Value], provider: &str) -> Vec<Account> {
    let reports = reports.iter();
    let reports = reports.filter(|report| report["provider"] == provider);
    let mut accounts: Vec<_> = reports
        .map(|report| {
            let windows = report["windows"].as_array().into_iter().flatten();
            let mut limits: Vec<_> = windows.filter_map(Limit::read).collect();
            limits.sort_by(|a, b| (a.minutes, &a.label).cmp(&(b.minutes, &b.label)));
            Account {
                name: report["account"].as_str().unwrap_or_default().into(),
                limits,
                error: report["error"].as_str().map(str::to_string),
            }
        })
        .collect();
    // The latest report comes last, and must not move an account.
    accounts.sort_by(|a, b| a.name.cmp(&b.name));
    accounts
}

impl Limit {
    fn read(window: &Value) -> Option<Self> {
        let text = |key: &str| window[key].as_str().unwrap_or_default().to_string();
        let label = text("label");
        let period = split(&label).map(|(minutes, _)| minutes);
        Some(Self {
            id: text("id"),
            minutes: window["windowMinutes"].as_i64().or(period),
            percent: window["usedPercent"].as_f64()?,
            resets: text("resetsAt").parse().ok(),
            label,
        })
    }

    /// Such as `Week, Fable`.
    pub fn name(&self) -> String {
        let Some((minutes, model)) = split(&self.label) else {
            return self.label.clone();
        };
        let period = match minutes {
            0..DAY => format!("{} hours", minutes / HOUR),
            DAY => "Day".into(),
            _ if minutes == 7 * DAY => "Week".into(),
            _ => format!("{} days", minutes / DAY),
        };
        match model {
            Some(model) => format!("{period}, {}", capitalized(model)),
            None => period,
        }
    }

    /// Such as `weekly Fable limit`.
    fn long_name(&self) -> String {
        let Some((minutes, model)) = split(&self.label) else {
            return format!("{} limit", self.label);
        };
        let period = match minutes {
            0..DAY => format!("{}-hour", minutes / HOUR),
            DAY => "daily".into(),
            _ if minutes == 7 * DAY => "weekly".into(),
            _ => format!("{}-day", minutes / DAY),
        };
        match model {
            Some(model) => format!("{period} {} limit", capitalized(model)),
            None => format!("{period} limit"),
        }
    }

    /// Whether it started again since the engine's last look, so the number is old.
    pub fn is_over(&self, now: DateTime<Local>) -> bool {
        self.resets.is_some_and(|time| time <= now)
    }

    pub fn level(&self, now: DateTime<Local>) -> Level {
        let passed = self.minutes.zip(self.resets).map(|(minutes, resets)| {
            let left = (resets - now).num_seconds() as f64 / 60.;
            100. * (1. - left / minutes as f64)
        });
        let too_fast = passed.is_some_and(|passed| self.percent > passed);
        if self.is_over(now) {
            Level::Normal
        } else if self.percent >= 100. {
            Level::Critical
        } else if self.percent >= NEARLY_USED || self.percent >= PACE_COUNTS && too_fast {
            Level::High
        } else {
            Level::Normal
        }
    }

    /// When it starts again, such as `in 2 h 45 min` or `Tue 09:00`.
    pub fn resets(&self, now: DateTime<Local>) -> Option<String> {
        let time = self.resets?;
        let left = time - now;
        // The seconds count as a minute, so that this never says 0.
        let minutes = (left.num_seconds() + 59) / 60;
        Some(match left {
            _ if minutes < HOUR => format!("in {minutes} min"),
            _ if minutes < DAY => format!("in {} h {} min", minutes / HOUR, minutes % HOUR),
            // A week from now has the same name as today.
            left if left < TimeDelta::days(6) => time.format("%a %H:%M").to_string(),
            _ => time.format("%b %-d, %H:%M").to_string(),
        })
    }

    /// Such as `82% of the 5-hour limit used. Resets in 2 h 45 min.`
    pub fn sentence(&self, now: DateTime<Local>) -> String {
        let (percent, name) = (usage::percentage(self.percent), self.long_name());
        let resets = self.resets(now).filter(|_| !self.is_over(now));
        let resets = resets.map_or(String::new(), |time| format!(" Resets {time}."));
        format!("{percent} of the {name} used.{resets}")
    }

    fn counts_for(&self, model: &str) -> bool {
        let only = split(&self.label).and_then(|(_, only)| only);
        only.is_none_or(|only| model.to_lowercase().contains(&only.to_lowercase()))
    }
}

/// The minutes of a label such as `7d fable`, and the only model that it counts for.
fn split(label: &str) -> Option<(i64, Option<&str>)> {
    let (period, model) = match label.split_once(' ') {
        Some((period, model)) => (period, Some(model)),
        None => (label, None),
    };
    let hours = period.strip_suffix('h').map(|count| (count, HOUR));
    let (count, unit) = hours.or(period.strip_suffix('d').map(|count| (count, DAY)))?;
    Some((count.parse::<i64>().ok()? * unit, model))
}

fn capitalized(word: &str) -> String {
    let mut letters = word.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    first.chain(letters.as_str().chars()).collect()
}

/// Warnings that you closed, in any thread, and when their limits start again. The
/// engine's times can differ a little between reports, so they don't tell warnings apart.
#[derive(Default)]
pub struct Closed(HashMap<String, Option<DateTime<Local>>>);

impl Global for Closed {}

impl Closed {
    pub fn close(&mut self, warning: &Warning) {
        self.0.insert(warning.key.clone(), warning.resets);
    }

    pub fn has(&self, warning: &Warning, now: DateTime<Local>) -> bool {
        let until = self.0.get(&warning.key);
        until.is_some_and(|until| until.is_none_or(|time| now < time))
    }
}

pub struct Warning {
    /// The limit, and whether it is reached.
    key: String,
    resets: Option<DateTime<Local>>,
    pub text: String,
}

/// Says that the model's provider runs short. While one of its accounts has room, omo
/// can switch to that one.
pub fn warning(
    reports: &[Value],
    provider: &str,
    model: &str,
    now: DateTime<Local>,
) -> Option<Warning> {
    let accounts = accounts(reports, provider);
    let shortest = |account: &Account| {
        let limits = account.limits.iter();
        let short = limits.filter(|limit| limit.counts_for(model));
        let short = short.filter(|limit| limit.level(now) != Level::Normal);
        let limit = short.max_by(|a, b| a.percent.total_cmp(&b.percent))?;
        let name = usage::provider_name(provider);
        let name = match accounts.len() {
            1 => name.to_string(),
            _ => format!("{name} ({})", account.name),
        };
        let warning = Warning {
            key: format!(
                "{provider} {} {} {}",
                account.name,
                limit.id,
                limit.percent >= 100.
            ),
            resets: limit.resets,
            text: format!("{name}: {}", limit.sentence(now)),
        };
        Some((limit.percent, warning))
    };
    let short: Option<Vec<_>> = accounts.iter().map(shortest).collect();
    let last = short?.into_iter().min_by(|a, b| a.0.total_cmp(&b.0))?;
    Some(last.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;
    use serde_json::json;

    /// A Wednesday.
    fn now() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, 30, 16, 5, 0).unwrap()
    }

    fn window(label: &str, used: f64, minutes_left: i64) -> Value {
        let resets = now() + TimeDelta::minutes(minutes_left);
        json!({"id": label, "label": label, "usedPercent": used, "resetsAt": resets.to_rfc3339()})
    }

    fn report(account: &str, windows: &[Value]) -> Value {
        json!({"provider": "anthropic-subscription", "account": account, "windows": windows})
    }

    fn limit(label: &str, used: f64, minutes_left: i64) -> Limit {
        Limit::read(&window(label, used, minutes_left)).unwrap()
    }

    #[test]
    fn limits_have_names_and_go_from_short_to_long() {
        let labels = ["7d fable", "30d", "7d", "5h", "1d", "Credits"];
        let windows = labels.map(|label| window(label, 1., 60));
        let accounts = accounts(&[report("a", &windows)], "anthropic-subscription");
        let names: Vec<_> = accounts[0].limits.iter().map(Limit::name).collect();
        assert_eq!(
            names,
            [
                "Credits",
                "5 hours",
                "Day",
                "Week",
                "Week, Fable",
                "30 days"
            ]
        );
    }

    #[test]
    fn unknown_use_is_not_zero() {
        let unknown = json!({"label": "5h", "usedPercent": null});
        let accounts = accounts(&[report("a", &[unknown])], "anthropic-subscription");
        assert!(accounts[0].limits.is_empty());
    }

    #[test]
    fn reset_times_are_never_ambiguous() {
        let resets = |minutes| limit("7d", 1., minutes).resets(now()).unwrap();
        assert_eq!(resets(1), "in 1 min");
        assert_eq!(resets(165), "in 2 h 45 min");
        assert_eq!(resets(5 * DAY + 1015), "Tue 09:00");
        assert_eq!(resets(6 * DAY + 1087), "Jan 6, 10:12");
    }

    #[test]
    fn a_limit_runs_short_if_it_ends_before_its_time() {
        let level = |used, minutes_left| limit("5h", used, minutes_left).level(now());
        assert_eq!(level(24., 165), Level::Normal);
        // Four of five hours passed.
        assert_eq!(level(75., 60), Level::Normal);
        assert_eq!(level(85., 60), Level::High);
        // A long turn right after the reset.
        assert_eq!(level(20., 290), Level::Normal);
        assert_eq!(level(55., 200), Level::High);
        assert_eq!(level(92., 5), Level::High);
        assert_eq!(level(100., 5), Level::Critical);
        // It started again, so the number is old.
        assert_eq!(level(100., -1), Level::Normal);
    }

    #[test]
    fn a_closed_warning_comes_back_for_the_next_period_or_when_nothing_is_left() {
        let at = |used, minutes_left, now| {
            let reports = [report("a", &[window("5h", used, minutes_left)])];
            warning(&reports, "anthropic-subscription", "", now).unwrap()
        };
        let mut closed = Closed::default();
        closed.close(&at(92., 60, now()));
        assert!(closed.has(&at(95., 61, now()), now()));
        assert!(!closed.has(&at(100., 60, now()), now()));
        let later = now() + TimeDelta::hours(5);
        assert!(!closed.has(&at(92., 360, later), later));
    }

    #[test]
    fn warns_only_if_no_account_has_room_for_the_model() {
        let text = |reports: &[Value], model: &str| {
            warning(reports, "anthropic-subscription", model, now()).map(|warning| warning.text)
        };
        let short = report("home", &[window("5h", 92., 165), window("7d", 10., DAY)]);
        assert_eq!(
            text(std::slice::from_ref(&short), "claude-opus").unwrap(),
            "Claude: 92% of the 5-hour limit used. Resets in 2 h 45 min."
        );
        let room = report("work", &[window("5h", 10., 165)]);
        assert_eq!(text(&[short.clone(), room], "claude-opus"), None);
        let shorter = report("work", &[window("5h", 97., 165)]);
        let both = text(&[shorter, short], "claude-opus").unwrap();
        assert!(both.starts_with("Claude (home): 92%"));

        let only = report("home", &[window("7d fable", 95., DAY)]);
        assert_eq!(text(std::slice::from_ref(&only), "claude-opus"), None);
        assert_eq!(
            text(&[only], "claude-fable-5").unwrap(),
            "Claude: 95% of the weekly Fable limit used. Resets Thu 16:05."
        );
        assert_eq!(text(&[], "claude-opus"), None);
    }
}
