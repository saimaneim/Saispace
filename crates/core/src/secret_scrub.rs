//! Redacts credentials before text reaches the `memories` table (and its FTS
//! index). Known token shapes are always redacted; `NAME=value` is redacted
//! when `NAME` is a secret stored in the vault or looks like a credential.

use regex::Regex;
use std::sync::LazyLock;

pub const REDACTED: &str = "[REDACTED]";

static TOKEN_SHAPES: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(concat!(
        r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z ]*PRIVATE KEY-----|\z)",
        r"|\b(?:sk-ant-|sk-proj-|sk-)[A-Za-z0-9_\-]{20,}",
        r"|\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{30,}|\bgithub_pat_[A-Za-z0-9_]{40,}",
        r"|\bglpat-[A-Za-z0-9_\-]{20,}",
        r"|\bxox[abprs]-[A-Za-z0-9-]{10,}",
        r"|\bxapp-[A-Za-z0-9-]{20,}|\bhooks\.slack\.com/services/[A-Za-z0-9/]{20,}",
        r"|\b(?:AKIA|ASIA)[0-9A-Z]{16}\b",
        r"|\bAIza[0-9A-Za-z_\-]{35}|\bGOCSPX-[0-9A-Za-z_\-]{20,}",
        r"|\b(?:sk|rk)_(?:live|test)_[0-9A-Za-z]{20,}|\bwhsec_[0-9A-Za-z]{20,}",
        r"|\bnpm_[A-Za-z0-9]{36}|\bpypi-[A-Za-z0-9_\-]{40,}|\bhf_[A-Za-z0-9]{30,}",
        r"|\bsbp_[a-f0-9]{40}|\b[0-9]{8,10}:[A-Za-z0-9_\-]{35}\b",
        r"|\beyJ[A-Za-z0-9_\-]{10,}\.eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}",
        r"|\b[a-z][a-z0-9+.\-]*://[^\s:/@]*:[^\s@/]{3,}@",
    ))
    .ok()
});

/// `KEY=value`, `KEY: value` or `"KEY": "value"`, single quotes included;
/// group 1 is the key, group 2 the value.
static ASSIGNMENT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"(?i)["']?\b([A-Z][A-Z0-9_]*(?:PASSWORD|PASSWD|SECRET|TOKEN|API_?KEY|PRIVATE_KEY)|[A-Z][A-Z0-9_]{2,})["']?\s*[:=]\s*["']?([^\s"'`,;]{8,})"#)
        .ok()
});

static CREDENTIAL_NAME: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)(PASSWORD|PASSWD|SECRET|TOKEN|API_?KEY|PRIVATE_KEY|ACCESS_KEY)$").ok()
});

/// `Authorization: Bearer <token>`; group 1 is what stays.
static BEARER: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)\b(bearer\s+)([A-Za-z0-9._~+/\-]{16,}=*)").ok());

/// `--password value`; group 1 is what stays. The value needs a digit, so
/// prose about a flag is kept.
static FLAG: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(--(?:[a-z]+-)*(?:password|passwd|secret|token|api-?key)[ =]["']?)([^\s"'`,;]{8,})"#,
    )
    .ok()
});

/// `KEY=value` of any length, so a short secret is still found by
/// [`has_credential_assignment`] even when [`scrub`] leaves it alone.
static ANY_ASSIGNMENT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"(?i)["']?\b([A-Z_][A-Z0-9_]*)["']?\s*[:=]\s*["']?([^\s"'`,;]+)"#).ok()
});

/// Placeholders people write in docs; never worth redacting.
fn is_placeholder(value: &str) -> bool {
    let v = value.trim_matches(|c| c == '<' || c == '>' || c == '$' || c == '{' || c == '}');
    v.chars()
        .all(|c| c == '*' || c == 'x' || c == 'X' || c == '.')
        || value.starts_with('$')
        || value.starts_with('<')
}

/// Returns `text` with credentials replaced by [`REDACTED`] and how many were
/// replaced.
#[must_use]
pub fn scrub(text: &str) -> (String, usize) {
    // The patterns are constants covered by tests; `None` cannot happen.
    let (Some(token_re), Some(assignment), Some(credential), Some(bearer), Some(flag)) = (
        TOKEN_SHAPES.as_ref(),
        ASSIGNMENT.as_ref(),
        CREDENTIAL_NAME.as_ref(),
        BEARER.as_ref(),
        FLAG.as_ref(),
    ) else {
        return (text.to_string(), 0);
    };
    let mut count = 0;
    let shaped = token_re.replace_all(text, |caps: &regex::Captures| {
        count += 1;
        let m = &caps[0];
        // Keep the scheme and user of a URL so the note still makes sense.
        if let Some(at) = m.find("://") {
            let user_end = m[at + 3..].find(':').map_or(m.len(), |i| at + 3 + i);
            return format!("{}:{REDACTED}@", &m[..user_end]);
        }
        REDACTED.to_string()
    });
    let mut after_prefix = |caps: &regex::Captures| {
        let value = &caps[2];
        if is_placeholder(value) || !value.contains(|c: char| c.is_ascii_digit()) {
            return caps[0].to_string();
        }
        count += 1;
        format!("{}{REDACTED}", &caps[1])
    };
    let shaped = bearer.replace_all(&shaped, &mut after_prefix);
    let shaped = flag.replace_all(&shaped, &mut after_prefix);
    let assigned = assignment.replace_all(&shaped, |caps: &regex::Captures| {
        let key = &caps[1];
        let value = &caps[2];
        if !credential.is_match(key) || is_placeholder(value) || value == REDACTED {
            return caps[0].to_string();
        }
        count += 1;
        caps[0].replacen(value, REDACTED, 1)
    });
    (assigned.into_owned(), count)
}

/// Whether `text` assigns a credential-named key any value, however short.
/// [`scrub`] only redacts values of 8 characters or more, so a short one
/// (`password=hunter2`) would otherwise be kept verbatim; callers that
/// persist text where no redaction follows drop it instead.
#[must_use]
pub fn has_credential_assignment(text: &str) -> bool {
    let (Some(assignment), Some(credential)) = (ANY_ASSIGNMENT.as_ref(), CREDENTIAL_NAME.as_ref())
    else {
        return false;
    };
    assignment.captures_iter(text).any(|caps: regex::Captures| {
        let key = &caps[1];
        let value = &caps[2];
        credential.is_match(key) && !is_placeholder(value) && value != REDACTED
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_compile() {
        assert!(TOKEN_SHAPES.is_some() && ASSIGNMENT.is_some() && CREDENTIAL_NAME.is_some());
    }

    #[test]
    fn redacts_known_shapes_and_named_values() {
        let text = "token ghp_abcdefghijklmnopqrstuvwxyz0123456789 y \
                    OPENAI_API_KEY=sk-proj-abcdefghijklmnopqrstuvwx \
                    url postgres://app:hunter2secret@db:5432/app";
        let (out, n) = scrub(text);
        assert!(!out.contains("ghp_abc"), "{out}");
        assert!(!out.contains("sk-proj"), "{out}");
        assert!(!out.contains("hunter2"), "{out}");
        assert!(out.contains("postgres://app:[REDACTED]@db"), "{out}");
        assert_eq!(n, 3, "{out}");
    }

    #[test]
    fn leaves_ordinary_notes_and_placeholders_alone() {
        for text in [
            "Usa WAL: PRAGMA journal_mode=WAL para varios lectores",
            "API_KEY=<tu clave> o API_KEY=$OPENAI_API_KEY",
            "TIMEOUT=30000 y RETRIES=5",
            "PASSWORD=********",
        ] {
            assert_eq!(scrub(text), (text.to_string(), 0), "{text}");
        }
    }

    #[test]
    fn skips_exact_redacted_marker_but_redacts_embedded_secrets() {
        assert_eq!(
            scrub("PASSWORD=[REDACTED]"),
            ("PASSWORD=[REDACTED]".to_string(), 0)
        );
        let (out, n) = scrub("PASSWORD=[REDACTED]real_secret");
        assert_eq!(out, "PASSWORD=[REDACTED]");
        assert_eq!(n, 1);
    }

    #[test]
    fn finds_quoted_and_short_credential_assignments() {
        for text in [
            r#""password":"hunter2""#,
            "password='hunter2'",
            "PASSWORD=hunter2",
            "db_password: hunter2",
        ] {
            assert!(has_credential_assignment(text), "{text}");
        }
        for text in ["PASSWORD=<tu clave>", "PASSWORD=****", "TIMEOUT=30000"] {
            assert!(!has_credential_assignment(text), "{text}");
        }
        let (out, n) = scrub(r#"{"password": "hunter2secret"}"#);
        assert!(!out.contains("hunter2secret"), "{out}");
        assert_eq!(n, 1, "{out}");
    }

    #[test]
    fn redacts_tokens_that_carry_no_assignment() {
        let digits = "0123456789".repeat(4);
        for text in [
            format!("curl -H 'Authorization: Bearer abc.{digits}'"),
            format!("deploy --api-key x{digits}"),
            format!("npm_{}", &digits[..36]),
            format!("sk_test_{digits}"),
            "redis://:hunter2@cache:6379".to_string(),
            "-----BEGIN PRIVATE KEY-----\nMIIE cut before the end".to_string(),
        ] {
            let (clean, count) = scrub(&text);
            assert_eq!(count, 1, "{clean}");
            assert!(clean.contains(REDACTED), "{clean}");
            assert!(!clean.contains("0123456789"), "{clean}");
            assert!(
                !clean.contains("hunter2") && !clean.contains("MIIE"),
                "{clean}"
            );
        }
    }

    #[test]
    fn keeps_prose_about_tokens_and_flags() {
        for text in [
            "Use --password carefully and a Bearer authentication scheme",
            "pass --token $GITHUB_TOKEN_2026",
            "the bearer of-the-certificate-chain signs",
        ] {
            assert_eq!(scrub(text), (text.to_string(), 0));
        }
    }
}
