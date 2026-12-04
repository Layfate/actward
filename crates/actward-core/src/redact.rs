//! Best-effort secret redaction.
//!
//! Secrets are replaced with `[REDACTED:<detector>:<hash4>]`, where `hash4`
//! is the first four hex characters of the secret's SHA-256. The same secret
//! is recognisable across events without the secret itself being stored.
//!
//! This catches common, well-formed credentials. It does not and cannot catch
//! every secret, so it is described as best-effort everywhere it is surfaced.

use crate::pin::sha256_hex;
use regex::{Captures, Regex};
use serde_json::Value;
use std::borrow::Cow;
use std::sync::LazyLock;

struct Detector {
    id: &'static str,
    re: Regex,
    /// Capture group holding the secret. 0 = the whole match.
    group: usize,
}

static DETECTORS: LazyLock<Vec<Detector>> = LazyLock::new(|| {
    let d = |id, pattern: &str, group| Detector {
        id,
        re: Regex::new(pattern).expect("built-in redaction pattern must compile"),
        group,
    };
    // Order matters: more specific prefixes first (sk-ant- before sk-).
    vec![
        d(
            "private-key",
            r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
            0,
        ),
        d("anthropic-key", r"\bsk-ant-[A-Za-z0-9_\-]{20,}", 0),
        d(
            "openai-key",
            r"\bsk-(?:proj-|svcacct-)?[A-Za-z0-9_\-]{20,}",
            0,
        ),
        d("aws-access-key", r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b", 0),
        d(
            "github-token",
            r"\b(?:gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{60,})",
            0,
        ),
        d("slack-token", r"\bxox[abposr]-[A-Za-z0-9\-]{10,}", 0),
        d(
            "stripe-key",
            r"\b(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{20,}",
            0,
        ),
        d("google-api-key", r"\bAIza[0-9A-Za-z_\-]{35}\b", 0),
        d(
            "jwt",
            r"\beyJ[A-Za-z0-9_\-]{8,}\.eyJ[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{10,}",
            0,
        ),
        d(
            "dotenv-secret",
            r#"(?im)^[ \t]*(?:export[ \t]+)?[A-Z0-9_]*(?:SECRET|TOKEN|PASSWORD|PASSWD|API_KEY|APIKEY|PRIVATE_KEY|ACCESS_KEY)[A-Z0-9_]*[ \t]*=[ \t]*["']?([^\s"'\[][^\s"']{5,})["']?[ \t]*$"#,
            1,
        ),
    ]
});

/// The ids of every built-in detector.
pub fn detector_ids() -> Vec<&'static str> {
    DETECTORS.iter().map(|d| d.id).collect()
}

fn marker(id: &str, secret: &str) -> String {
    format!("[REDACTED:{id}:{}]", &sha256_hex(secret.as_bytes())[..4])
}

/// Redact secrets in a string. Returns the input unchanged (borrowed) when
/// nothing matched, plus the number of secrets replaced.
pub fn redact_str(input: &str) -> (Cow<'_, str>, usize) {
    let mut text: Cow<'_, str> = Cow::Borrowed(input);
    let mut count = 0usize;
    for det in DETECTORS.iter() {
        if !det.re.is_match(&text) {
            continue;
        }
        let replaced = det.re.replace_all(&text, |caps: &Captures<'_>| {
            let whole = caps.get(0).expect("group 0 always exists");
            let Some(secret) = caps.get(det.group) else {
                return whole.as_str().to_owned();
            };
            count += 1;
            if det.group == 0 {
                marker(det.id, secret.as_str())
            } else {
                // Replace only the captured value, keep the rest (e.g. `KEY=`).
                let start = secret.start() - whole.start();
                let end = secret.end() - whole.start();
                let w = whole.as_str();
                format!(
                    "{}{}{}",
                    &w[..start],
                    marker(det.id, secret.as_str()),
                    &w[end..]
                )
            }
        });
        text = Cow::Owned(replaced.into_owned());
    }
    (text, count)
}

/// Redact every string inside a JSON value in place. Returns the number of
/// secrets replaced.
pub fn redact_value(value: &mut Value) -> usize {
    match value {
        Value::String(s) => {
            let (out, n) = redact_str(s);
            if n > 0 {
                *s = out.into_owned();
            }
            n
        }
        Value::Array(items) => items.iter_mut().map(redact_value).sum(),
        Value::Object(map) => map.values_mut().map(redact_value).sum(),
        _ => 0,
    }
}

/// A redacted copy of a JSON value.
pub fn redacted(value: &Value) -> Value {
    let mut v = value.clone();
    redact_value(&mut v);
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn leaves_clean_text_borrowed() {
        let (out, n) = redact_str("nothing to see here");
        assert!(matches!(out, Cow::Borrowed(_)));
        assert_eq!(n, 0);
    }

    #[test]
    fn same_secret_same_marker() {
        let (a, _) = redact_str("ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        let (b, _) = redact_str("token: ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        assert!(a.starts_with("[REDACTED:github-token:"));
        assert!(b.ends_with(a.as_ref()));
    }

    #[test]
    fn dotenv_keeps_the_key_name() {
        let (out, n) = redact_str("DATABASE_PASSWORD=hunter2hunter2\nDEBUG=true");
        assert_eq!(n, 1);
        assert!(out.starts_with("DATABASE_PASSWORD=[REDACTED:dotenv-secret:"));
        assert!(out.ends_with("\nDEBUG=true"));
    }

    #[test]
    fn redacts_inside_json() {
        let mut v = json!({"content":[{"type":"text","text":"key sk-ant-api03-abcdefghijklmnopqrstuvwxyz"}],"n":1});
        assert_eq!(redact_value(&mut v), 1);
        assert!(
            v["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("[REDACTED:anthropic-key:")
        );
    }
}
