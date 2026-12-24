//! Redacts credentials before text reaches the `memories` table (and its FTS
//! index). Known token shapes are always redacted; `NAME=value` is redacted
//! when `NAME` looks like a credential. `--password word` is redacted when the
//! text around it reads as a command and left alone when it reads as prose.

use regex::{Captures, Regex};
use std::sync::LazyLock;

pub const REDACTED: &str = "[REDACTED]";

/// A shorter value is not worth a guess.
const MIN_SHORT_CHARS: usize = 4;
/// From here on, any value of a credential is redacted.
const MIN_VALUE_CHARS: usize = 8;

/// What code writes where a password goes.
const NOT_A_VALUE: &[&str] = &[
    "argon2", "base64", "bool", "bytes", "char", "empty", "false", "none", "null", "optional",
    "required", "sha256", "sha512", "string", "text", "true", "varchar",
];

/// What people write after the name of a flag when they talk about it.
const FLAG_NOUNS: &[&str] = &[
    "argument",
    "field",
    "flag",
    "flags",
    "instead",
    "option",
    "options",
    "parameter",
    "prompt",
    "setting",
    "value",
    "variable",
];

/// Words that come before a flag in a sentence, not in a command.
const PROSE_BEFORE_A_FLAG: &[&str] = &[
    "a", "and", "avoid", "con", "de", "el", "la", "never", "o", "or", "pass", "passing", "sin",
    "the", "use", "using", "via", "with", "without", "y", "your",
];

struct Patterns {
    tokens: Regex,
    /// `KEY=value`, `KEY: value` or `"KEY": "value"`, for keys that end like a
    /// credential: group 1 is the key and 2 the separator.
    assignment: Regex,
    /// `Authorization: Bearer <token>` or `Basic <base64>`; group 1 stays.
    bearer: Regex,
    /// `--password value`; group 1 is the name and 2 the separator.
    flag: Regex,
    password_name: Regex,
}

/// A value in double quotes, in single quotes or bare: groups 3, 4 and 5.
const VALUE: &str = r#"(?:"([^"\n]+)"|'([^'\n]+)'|["']?([^\s"'`,;]+))"#;

impl Patterns {
    fn compile() -> Option<Self> {
        let assignment = concat!(
            r"(?i)\b([A-Z0-9_]*(?:PASSWORD|PASSWD|PASSPHRASE|SECRET_?KEY|SECRET|TOKEN|API[_\-]?KEY|PRIVATE_KEY",
            r"|ACCESS_KEY|(?:DB|SQL|USER|ROOT|ADMIN|SMTP|MAIL|FTP|SSH|SUDO|REDIS|MONGO|AUTH)_?PASS))",
            r#"["']?\s*([:=])\s*"#
        );
        let flag = r"(?i)--(?:[a-z]+-)*(password|passwd|passphrase|secret|token|api-?key)([ =])";
        Some(Self {
            tokens: Regex::new(TOKEN_SHAPES).ok()?,
            assignment: Regex::new(&format!("{assignment}{VALUE}")).ok()?,
            bearer: Regex::new(
                r#"(?i)\b(bearer\s+|authorization["']?\s*[:=]\s*["']?basic\s+)([A-Za-z0-9._~+/\-]{16,}=*)"#,
            )
            .ok()?,
            flag: Regex::new(&format!("{flag}{VALUE}")).ok()?,
            password_name: Regex::new(r"(?i)(?:PASSWORD|PASSWD|PASSPHRASE|SECRET|_?PASS)$").ok()?,
        })
    }
}

const TOKEN_SHAPES: &str = concat!(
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
    r"|\bSG\.[A-Za-z0-9_\-]{22}\.[A-Za-z0-9_\-]{43}|\bSK[0-9a-f]{32}\b",
    r"|\bdo[opr]_v1_[a-f0-9]{64}",
    r"|\b[MNO][A-Za-z0-9_\-]{23,27}\.[A-Za-z0-9_\-]{6}\.[A-Za-z0-9_\-]{27,}",
    r"|\bdiscord(?:app)?\.com/api/webhooks/[0-9]{17,20}/[A-Za-z0-9_\-]{60,}",
    r"|\b[a-z][a-z0-9+.\-]*://[^\s:/@]*:[^\s@/]{3,}(?:@[^\s@/?#]*)*@",
);

static PATTERNS: LazyLock<Option<Patterns>> = LazyLock::new(Patterns::compile);

/// Placeholders people write in docs; never worth redacting.
fn is_placeholder(value: &str) -> bool {
    let v = value.trim_matches(|c| c == '<' || c == '>' || c == '$' || c == '{' || c == '}');
    v.chars()
        .all(|c| c == '*' || c == 'x' || c == 'X' || c == '.')
        || value.starts_with('$')
        || value.starts_with('<')
}

fn has_digit(value: &str) -> bool {
    value.contains(|c: char| c.is_ascii_digit())
}

/// One match of [`Patterns::assignment`] or [`Patterns::flag`].
struct Candidate<'t> {
    name: &'t str,
    separator: &'t str,
    value: regex::Match<'t>,
    quoted: bool,
    /// Nothing between the separator and the value: `KEY=value`, not code or
    /// prose (`key = value`, `key: value`).
    tight: bool,
}

impl<'t> Candidate<'t> {
    fn new(caps: &Captures<'t>) -> Option<Self> {
        let quoted = caps.get(3).or_else(|| caps.get(4));
        let separator = caps.get(2)?;
        let value = quoted.or_else(|| caps.get(5))?;
        Some(Self {
            name: caps.get(1)?.as_str(),
            separator: separator.as_str(),
            quoted: quoted.is_some(),
            tight: separator.end() == value.start(),
            value,
        })
    }

    fn is_set(&self) -> bool {
        let value = self.value.as_str();
        // `Password::Hashed` is a path, not an assignment.
        !is_placeholder(value) && value != REDACTED && !value.starts_with(':')
    }

    /// `token: string):`, a type or a keyword with the code around it.
    fn is_code_word(&self) -> bool {
        let word = self
            .value
            .as_str()
            .trim_end_matches([')', ']', '}', '>', ':', '?'])
            .to_ascii_lowercase();
        NOT_A_VALUE.contains(&word.as_str())
    }

    /// `=` or an environment-style name: a setting, not a sentence.
    fn is_setting(&self) -> bool {
        self.separator == "=" || !self.name.contains(|c: char| c.is_ascii_lowercase())
    }

    fn is_assigned_secret(&self, patterns: &Patterns) -> bool {
        let value = self.value.as_str();
        let first = value.split_whitespace().next().unwrap_or_default();
        // `_token: Type` is an unused name in code; `_authToken=` is npm's.
        let unused_name = self.name.starts_with('_') && !(self.tight && self.separator == "=");
        if !self.is_set() || unused_name || self.is_code_word() {
            return false;
        }
        if first.chars().count() >= MIN_VALUE_CHARS {
            return !self.is_error_about_a_key(value);
        }
        if !patterns.password_name.is_match(self.name) {
            return false;
        }
        if first.len() < value.trim().len() {
            return self.is_setting();
        }
        self.is_short_password(value)
    }

    /// `passphrase: Permission denied`: what ssh and gpg say, not a value.
    fn is_error_about_a_key(&self, value: &str) -> bool {
        self.name.to_ascii_lowercase().ends_with("passphrase")
            && self.separator == ":"
            && !self.quoted
            && !self.tight
            && value.chars().all(char::is_alphabetic)
    }

    /// `hunter2`, `p@ss` or `1234`, but not the types, keywords and calls that
    /// follow the same names in code.
    fn is_short_password(&self, value: &str) -> bool {
        if value.chars().count() < MIN_SHORT_CHARS
            || value.contains(['(', ')', '[', ']', '{', '}', '<', '>'])
        {
            return false;
        }
        let literal = self.quoted || self.tight;
        has_digit(value)
            || (literal && value.contains(|c: char| "@!#%^&*?".contains(c)))
            || (literal && self.is_setting() && value.chars().all(char::is_alphabetic))
    }

    /// `deploy --password word` ends there or goes on with a flag or a shell
    /// operator; `mysql -u root --password word shop` comes after another
    /// flag and its value. In a sentence, words go on both sides.
    fn is_in_a_command(&self, text: &str, flag: usize) -> bool {
        let before = text[..flag].rsplit(['\n', '`', '|', ';', '&']).next();
        let mut words = before.unwrap_or_default().split_whitespace().rev();
        let previous = words.next().unwrap_or_default();
        if PROSE_BEFORE_A_FLAG.contains(&previous.to_ascii_lowercase().as_str()) {
            return false;
        }
        let after_a_flag =
            previous.starts_with('-') || words.next().is_some_and(|w| w.starts_with('-'));
        let after = text[self.value.end()..].trim_start_matches([' ', '\t']);
        let ends = after.is_empty()
            || after.starts_with([
                '\n', '\r', '-', '|', '&', ';', '<', '>', '`', '\\', '"', '\'',
            ]);
        after_a_flag || ends
    }

    fn is_flag_secret(&self, patterns: &Patterns, text: &str, flag: usize) -> bool {
        let value = self.value.as_str();
        if !self.is_set() || self.is_code_word() || value.starts_with('-') {
            return false;
        }
        let is_password = patterns.password_name.is_match(self.name);
        let length = value.chars().count();
        if self.separator == " " && !self.quoted && value.chars().all(char::is_alphabetic) {
            return (length >= MIN_VALUE_CHARS || (is_password && length >= MIN_SHORT_CHARS))
                && !FLAG_NOUNS.contains(&value.to_ascii_lowercase().as_str())
                && self.is_in_a_command(text, flag);
        }
        if length >= MIN_VALUE_CHARS {
            return has_digit(value) || self.quoted || self.separator == "=";
        }
        is_password && has_digit(value) && self.is_short_password(value)
    }
}

/// Replaces the value of each match that `is_secret`, which also gets where
/// the match starts.
fn redact_values(
    text: &str,
    regex: &Regex,
    count: &mut usize,
    is_secret: impl Fn(&Candidate, usize) -> bool,
) -> String {
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for caps in regex.captures_iter(text) {
        let start = caps.get(0).map_or(0, |m| m.start());
        let Some(found) = Candidate::new(&caps).filter(|c| is_secret(c, start)) else {
            continue;
        };
        out.push_str(&text[from..found.value.start()]);
        out.push_str(REDACTED);
        from = found.value.end();
        *count += 1;
    }
    out.push_str(&text[from..]);
    out
}

/// Returns `text` with credentials replaced by [`REDACTED`] and how many were
/// replaced.
#[must_use]
pub fn scrub(text: &str) -> (String, usize) {
    scrub_with(PATTERNS.as_ref(), text)
}

/// Without patterns nothing can be checked, so nothing is let through.
fn scrub_with(patterns: Option<&Patterns>, text: &str) -> (String, usize) {
    let Some(patterns) = patterns else {
        return (REDACTED.to_string(), 1);
    };
    let mut count = 0;
    let shaped = patterns.tokens.replace_all(text, |caps: &Captures| {
        count += 1;
        let m = &caps[0];
        // Keep the scheme and user of a URL so the note still makes sense.
        if let Some(at) = m.find("://") {
            let user_end = m[at + 3..].find(':').map_or(m.len(), |i| at + 3 + i);
            return format!("{}:{REDACTED}@", &m[..user_end]);
        }
        REDACTED.to_string()
    });
    let shaped = patterns.bearer.replace_all(&shaped, |caps: &Captures| {
        if is_placeholder(&caps[2]) || !(has_digit(&caps[2]) || caps[2].ends_with('=')) {
            return caps[0].to_string();
        }
        count += 1;
        format!("{}{REDACTED}", &caps[1])
    });
    let flags = redact_values(&shaped, &patterns.flag, &mut count, |c, start| {
        c.is_flag_secret(patterns, &shaped, start)
    });
    let assigned = redact_values(&flags, &patterns.assignment, &mut count, |c, _| {
        c.is_assigned_secret(patterns)
    });
    (assigned, count)
}

/// Whether `text` holds a token of a known shape. Unlike [`scrub`], it does
/// not judge names and values, so an error message about a token passes.
#[must_use]
pub fn has_known_token(text: &str) -> bool {
    PATTERNS
        .as_ref()
        .is_none_or(|patterns| patterns.tokens.is_match(text))
}

/// Whether `text` assigns a credential-named key any value, however short.
/// [`scrub`] leaves alone a value it cannot tell from code or prose; callers
/// that persist text where no redaction follows drop it instead.
#[must_use]
pub fn has_credential_assignment(text: &str) -> bool {
    PATTERNS.as_ref().is_none_or(|patterns| {
        patterns
            .assignment
            .captures_iter(text)
            .filter_map(|caps| Candidate::new(&caps))
            .any(|c| c.is_set())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_compile_and_nothing_passes_without_them() {
        assert!(Patterns::compile().is_some());
        let (out, count) = scrub_with(None, "PASSWORD=hunter2secret");
        assert_eq!((out.as_str(), count), (REDACTED, 1));
    }

    #[test]
    fn a_label_in_front_does_not_hide_the_credential() {
        for (text, kept) in [
            ("env: PASSWORD=hunter2secret", "env: PASSWORD=[REDACTED]"),
            ("run=API_KEY=abcd1234efgh", "run=API_KEY=[REDACTED]"),
        ] {
            assert_eq!(scrub(text), (kept.to_string(), 1), "{text}");
            assert!(has_credential_assignment(text), "{text}");
        }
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

    #[test]
    fn redacts_passwords_without_digits_short_values_and_phrases() {
        for (text, kept) in [
            (
                "deploy --password=correcthorse now",
                "deploy --password=[REDACTED] now",
            ),
            (
                "deploy --password 'correct horse' now",
                "deploy --password '[REDACTED]' now",
            ),
            ("login --password hunter2", "login --password [REDACTED]"),
            ("PASSWORD=hunter2", "PASSWORD=[REDACTED]"),
            ("db_password: s3cr3t", "db_password: [REDACTED]"),
            ("DB_PASS=qwerty", "DB_PASS=[REDACTED]"),
            (
                "//registry.npmjs.org/:_authToken=abcdefgh",
                "//registry.npmjs.org/:_authToken=[REDACTED]",
            ),
            (r#""passphrase": "blue42""#, r#""passphrase": "[REDACTED]""#),
            (
                r#"PASSWORD="correct horse battery staple""#,
                r#"PASSWORD="[REDACTED]""#,
            ),
            (
                "db_password = 'correct horse battery'",
                "db_password = '[REDACTED]'",
            ),
        ] {
            assert_eq!(scrub(text), (kept.to_string(), 1), "{text}");
        }
    }

    #[test]
    fn redacts_a_plain_word_after_a_flag_only_in_a_command() {
        for text in [
            "deploy --password correcthorse",
            "mysql -u root --password correcthorse shop",
            "login --user ana --password qwerty --verbose",
            "run `app --token abcdefghij` first",
            "docker login --password correcthorse | tee log",
            "curl --password correcthorse \\\n  https://example.com",
        ] {
            let (clean, count) = scrub(text);
            assert_eq!(count, 1, "{clean}");
            assert!(
                !clean.contains("horse") && !clean.contains("qwerty") && !clean.contains("abcdef"),
                "{clean}"
            );
        }
        for text in [
            "use --password carefully",
            "the --password option asks for it",
            "drop --password altogether, it leaks",
            "both --user and --password together with a file",
            "never write --password in a script",
            "tar --password prompt",
        ] {
            assert_eq!(scrub(text), (text.to_string(), 0), "{text}");
        }
    }

    #[test]
    fn redacts_more_vendor_tokens() {
        let hex = "0123456789abcdef".repeat(4);
        let word = "aB3dE6gH9jK2mN5pQ8sT1vW4yZ7";
        for text in [
            format!("SG.{}.{word}{}", &word[..22], &word[..16]),
            format!("SK{}", &hex[..32]),
            format!("dop_v1_{hex}"),
            format!("doo_v1_{hex}"),
            format!("dor_v1_{hex}"),
            format!("M{}.GaBcDe.{word}", &word[..25]),
            format!(
                "https://discord.com/api/webhooks/123456789012345678/{word}{word}{}",
                &word[..14]
            ),
        ] {
            let (clean, count) = scrub(&format!("sent with {text} yesterday"));
            assert_eq!(count, 1, "{text} -> {clean}");
            assert!(!clean.contains(&text[text.len() - 12..]), "{clean}");
            assert!(clean.ends_with(" yesterday"), "{clean}");
        }
    }

    #[test]
    fn keeps_code_and_prose_that_only_look_like_credentials() {
        for text in [
            "max_token=4096 and next_token = null",
            "interface Login { password: string; token: string }",
            "def login(password=None, secret=str):",
            "def login(user, token: string):",
            "The form says \"password\": it is required",
            "password: ask the team lead",
            "error: unexpected token: found '}'",
            "SKU0123456789 and SK-1234 are product codes",
            "Send the SG.report.pdf file and dop_v1_ is the prefix",
            "use --password carefully, then --token as documented",
            "run --password-stdin instead",
            "PASS=3 FAIL=0, bypass=false",
            "pass --password --verbose1 to see it fail",
            r#"{"password": "Enter it here"}"#,
            "password = input()",
            "fn login(password: &str, secret: Vec<u8>, _token: AccessToken) {",
            "Password::Hashed and syn::token::Paren",
            "let password = match read() {",
            "Enter passphrase: Permission denied (publickey)",
            "password: sha256",
            "com.example.package.module.ClassName.method",
            "MTIzNDU2.short.value",
        ] {
            assert_eq!(scrub(text), (text.to_string(), 0), "{text}");
        }
    }
}
