//! Subscription accounts that need attention before the model can go on.

use chrono::{DateTime, Local};
use serde_json::{Value, json};

use crate::usage;

pub const PROVIDERS: [&str; 2] = ["anthropic-subscription", "chatgpt-subscription"];

/// An account that the engine doesn't use for now.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub provider: String,
    pub account: String,
    pub text: String,
    /// The engine skips the account by itself, and can be told to try it again.
    pub blocked: bool,
}

/// The problems behind a reply that failed. The engine's list can call an account
/// fine that it refuses to use, so this knows better.
pub fn failure(message: &Value) -> Vec<Problem> {
    let provider = message["provider"].as_str().unwrap_or_default();
    if message["stopReason"] != "error" || !PROVIDERS.contains(&provider) {
        return Vec::new();
    }
    let diagnostic = &message["providerDiagnostic"];
    if let Some(pool) = diagnostic["accountPool"]["accounts"].as_array() {
        let skipped = |account: &Value| json!({"name": account["name"], "blocked": true, "blockedReason": account["reason"]});
        return problems(provider, &pool.iter().map(skipped).collect());
    }
    if diagnostic["category"] == "auth" || message["errorCause"]["type"] == "sign_in_required" {
        return problems(provider, &json!([{"name": "", "signIn": "needs_sign_in"}]));
    }
    Vec::new()
}

/// Whether the engine's list of a provider's accounts has one that is signed in.
pub fn signed_in(accounts: &Value) -> bool {
    let mut accounts = accounts.as_array().into_iter().flatten();
    accounts.any(|account| account["signedOut"] != true && account["signIn"] != "needs_sign_in")
}

/// An account of a provider, as you manage it.
#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    /// What the engine calls it.
    pub name: String,
    pub label: String,
    /// What keeps it from being used.
    pub trouble: Option<String>,
    pub signed_out: bool,
    pub pinned: bool,
    /// The latest request of this thread used it.
    pub active: bool,
}

/// A way to use models: a subscription that you sign in to, or an API key.
#[derive(Clone, Debug, PartialEq)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub subscription: bool,
    pub configured: bool,
    /// Where the key comes from. omo can only remove the ones that it stores.
    pub source: Option<String>,
    /// The end of the key.
    pub hint: Option<String>,
    /// Changes with each sign-in.
    pub login: Option<String>,
}

/// The accounts in the engine's answer, in its order.
pub fn accounts(answer: &Value) -> Vec<Account> {
    let accounts = answer["accounts"].as_array().into_iter().flatten();
    let accounts = accounts.filter_map(|record| {
        let name = record["name"].as_str()?;
        Some(Account {
            name: name.into(),
            label: match record["displayName"].as_str() {
                Some(label) => format!("{label} ({name})"),
                None => name.into(),
            },
            trouble: trouble(record),
            signed_out: record["signedOut"] == true || record["signIn"] == "needs_sign_in",
            pinned: record["pinned"] == true,
            active: record["active"] == true,
        })
    });
    accounts.collect()
}

pub fn providers(answer: &Value) -> Vec<Provider> {
    let text = |value: &Value| value.as_str().map(str::to_string);
    let rows = answer["providers"].as_array().into_iter().flatten();
    let rows = rows.filter_map(|row| {
        let id = text(&row["id"])?;
        Some(Provider {
            name: match &*id {
                "anthropic-subscription" | "chatgpt-subscription" => {
                    usage::provider_name(&id).into()
                }
                _ => text(&row["name"]).unwrap_or(id.clone()),
            },
            subscription: row["authType"] == "oauth",
            configured: row["status"]["configured"] == true,
            source: text(&row["status"]["source"]),
            hint: text(&row["keyHint"]),
            login: text(&row["loginId"]),
            id,
        })
    });
    rows.collect()
}

/// The names in the order that has the account one place earlier.
pub fn moved_up(accounts: &[Account], name: &str) -> Vec<String> {
    let usable = accounts.iter().filter(|account| !account.signed_out);
    let mut names: Vec<_> = usable.map(|account| account.name.clone()).collect();
    if let Some(ix) = names.iter().position(|other| other == name)
        && ix > 0
    {
        names.swap(ix, ix - 1);
    }
    names
}

/// Why the engine doesn't use an account.
fn trouble(record: &Value) -> Option<String> {
    let blocked = record["blocked"] == true;
    if record["signIn"] == "needs_sign_in"
        || record["signedOut"] == true
        || record["blockedReason"] == "auth_error"
    {
        return Some("needs you to sign in again".into());
    }
    if record["paused"] == true || record["blockedReason"] == "rate_limit" {
        let until = record["blockedUntil"].as_i64();
        return Some(match until.and_then(DateTime::from_timestamp_millis) {
            Some(time) => {
                let time = time.with_timezone(&Local).format("%a %H:%M");
                format!("reached its limit. The engine tries again {time}")
            }
            None => "reached its limit".into(),
        });
    }
    blocked.then(|| "is blocked".into())
}

/// The problems in the engine's list of a provider's accounts.
pub fn problems(provider: &str, accounts: &Value) -> Vec<Problem> {
    let accounts = accounts.as_array().map(Vec::as_slice).unwrap_or_default();
    let problem = |record: &Value| {
        let account = record["name"].as_str()?;
        let blocked = record["blocked"] == true;
        let what = trouble(record)?;
        let name = usage::provider_name(provider);
        let text = match accounts.len() {
            1 => format!("{name} {what}."),
            _ => format!("{name} ({account}) {what}."),
        };
        Some(Problem {
            provider: provider.into(),
            account: account.into(),
            text,
            blocked,
        })
    };
    accounts.iter().filter_map(problem).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_accounts_behind_a_failed_reply() {
        let failed = |diagnostic: Value| {
            let message = json!({"stopReason": "error", "provider": PROVIDERS[0],
                "providerDiagnostic": diagnostic});
            let found = failure(&message).into_iter();
            found.map(|p| (p.account, p.blocked)).collect::<Vec<_>>()
        };
        let pool = json!([{"name": "a", "reason": "rate_limit"}]);
        let pool = json!({"category": "auth", "accountPool": {"accounts": pool}});
        assert_eq!(failed(pool), [("a".into(), true)]);
        assert_eq!(failed(json!({"category": "auth"})), [("".into(), false)]);
        assert_eq!(failed(json!({"category": "network"})), []);
    }

    #[test]
    fn knows_whether_an_account_is_signed_in() {
        let out = json!({"name": "a", "signedOut": true});
        let expired = json!({"name": "b", "signIn": "needs_sign_in"});
        assert!(!signed_in(&json!([])));
        assert!(!signed_in(&json!([out, expired])));
        assert!(signed_in(&json!([out, {"name": "c", "route": "siwc"}])));
    }

    #[test]
    fn moves_an_account_up_among_the_usable_ones() {
        let answer = json!({"accounts": [
            {"name": "a", "displayName": "Work"},
            {"name": "out", "signedOut": true},
            {"name": "b", "pinned": true},
        ]});
        let accounts = accounts(&answer);
        assert_eq!(accounts[0].label, "Work (a)");
        assert!(accounts[1].trouble.is_some() && accounts[2].pinned);
        assert_eq!(moved_up(&accounts, "b"), ["b", "a"]);
        assert_eq!(moved_up(&accounts, "a"), ["a", "b"]);
    }

    #[test]
    fn names_only_accounts_with_problems() {
        let problems = problems(
            PROVIDERS[0],
            &json!([
                {"name": "a", "blocked": false, "signIn": "signed_in"},
                {"name": "b", "blocked": true, "blockedReason": "rate_limit"},
                {"name": "c", "blocked": false, "signIn": "needs_sign_in"},
            ]),
        );
        let found: Vec<_> = problems.iter().map(|p| (&*p.text, p.blocked)).collect();
        let expected = [
            ("Claude (b) reached its limit.", true),
            ("Claude (c) needs you to sign in again.", false),
        ];
        assert_eq!(found, expected);
    }
}
