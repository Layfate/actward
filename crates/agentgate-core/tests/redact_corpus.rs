//! Redaction corpus: strings that must be redacted, and look-alikes that
//! must survive untouched. All "secrets" here are fake.

use agentgate_core::redact::redact_str;

const MUST_REDACT: &[(&str, &str)] = &[
    ("aws-access-key", "aws_access_key_id = AKIAIOSFODNN7EXAMPLE"),
    ("aws-access-key", "ASIAY34FZKBOKMUTVV7A is temporary"),
    ("github-token", "ghp_0123456789abcdefghijklmnopqrstuvwxyzAB"),
    (
        "github-token",
        "token=gho_16C7e42F292c6912E7710c838347Ae178B4a",
    ),
    (
        "github-token",
        "github_pat_11ABCDEFG0123456789_abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ012345",
    ),
    (
        "anthropic-key",
        "ANTHROPIC_API_KEY is sk-ant-api03-AbCdEfGhIjKlMnOpQrStUvWxYz0123456789",
    ),
    ("openai-key", "sk-proj-abcdefghijklmnopqrstuvwxyz0123456789"),
    ("openai-key", "key: sk-abcdefghijklmnopqrstuvwxyz012345"),
    (
        "slack-token",
        "xoxb-123456789012-1234567890123-AbCdEfGhIjKlMnOpQrStUvWx",
    ),
    ("stripe-key", "sk_live_51H8abcdefghijklmnopqrstuv"),
    ("stripe-key", "rk_test_abcdefghijklmnopqrstuvwx"),
    ("google-api-key", "AIzaSyA1234567890abcdefghijklmnopqrstuv"),
    (
        "jwt",
        "Authorization: Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U",
    ),
    (
        "private-key",
        "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQ\n-----END OPENSSH PRIVATE KEY-----",
    ),
    (
        "private-key",
        "-----BEGIN RSA PRIVATE KEY-----\nMIIEow\n-----END RSA PRIVATE KEY-----",
    ),
    ("dotenv-secret", "DATABASE_PASSWORD=correct-horse-battery"),
    (
        "dotenv-secret",
        "export STRIPE_SECRET=\"whsec_abcdef123456\"",
    ),
    ("dotenv-secret", "  my_api_key = 'q8w7e6r5t4y3'"),
];

const MUST_NOT_REDACT: &[&str] = &[
    "This task-list has 12 items",
    "ask-anything mode",
    "AKIA is a prefix but this is too short: AKIA1234",
    "ghp_short",
    "The sk- prefix alone sk-abc is fine",
    "PASSWORD_MIN_LENGTH=8",
    "TOKEN_EXPIRY=3600",
    "eyJhbGciOiJIUzI1NiJ9 alone is just base64 of a header",
    "-----BEGIN PUBLIC KEY-----\nMIIBIjAN\n-----END PUBLIC KEY-----",
    "-----BEGIN CERTIFICATE-----\nMIIC\n-----END CERTIFICATE-----",
    "const API_KEY = process.env.API_KEY;",
    "SECRET_NAME=",
    "https://github.com/agentgate/agentgate/blob/main/README.md",
    "uuid 0190c9a2-7b1e-7f3a-9c4d-2b8e6f1a3c5d",
    "sha256: 9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
];

#[test]
fn redacts_every_positive() {
    for (detector, input) in MUST_REDACT {
        let (out, n) = redact_str(input);
        assert!(n >= 1, "{detector} not detected in {input:?}");
        assert!(
            out.contains(&format!("[REDACTED:{detector}:")),
            "expected {detector} marker in {out:?} (input {input:?})"
        );
    }
}

#[test]
fn leaves_look_alikes_alone() {
    for input in MUST_NOT_REDACT {
        let (out, n) = redact_str(input);
        assert_eq!(n, 0, "false positive in {input:?}: {out}");
        assert_eq!(out, *input);
    }
}

#[test]
fn redaction_is_idempotent() {
    for (_, input) in MUST_REDACT {
        let (once, _) = redact_str(input);
        let (twice, n) = redact_str(&once);
        assert_eq!(n, 0, "re-redacting {once:?} found more");
        assert_eq!(once, twice);
    }
}
