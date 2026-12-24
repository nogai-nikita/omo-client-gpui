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

/// The problems in the engine's list of a provider's accounts.
pub fn problems(provider: &str, accounts: &Value) -> Vec<Problem> {
    let accounts = accounts.as_array().map(Vec::as_slice).unwrap_or_default();
    let problem = |record: &Value| {
        let account = record["name"].as_str()?;
        let blocked = record["blocked"] == true;
        let what = if record["signIn"] == "needs_sign_in"
            || record["signedOut"] == true
            || record["blockedReason"] == "auth_error"
        {
            "needs you to sign in again".into()
        } else if record["paused"] == true || record["blockedReason"] == "rate_limit" {
            let until = record["blockedUntil"].as_i64();
            match until.and_then(DateTime::from_timestamp_millis) {
                Some(time) => {
                    let time = time.with_timezone(&Local).format("%a %H:%M");
                    format!("reached its limit. The engine tries again {time}")
                }
                None => "reached its limit".to_string(),
            }
        } else if blocked {
            "is blocked".into()
        } else {
            return None;
        };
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
