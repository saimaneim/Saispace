//! The command an agent runs for each hook, in the words its shell knows.

/// `command` (a line for `sh`) as this platform's agents run it, answering in
/// `dialect` when the agent does not read Claude's envelope.
pub(crate) fn installed(dialect: Option<&str>, command: &str) -> String {
    if cfg!(windows) {
        for_windows(dialect, command)
    } else {
        for_sh(dialect, command)
    }
}

pub(crate) fn for_sh(dialect: Option<&str>, command: &str) -> String {
    dialect.map_or_else(
        || command.to_string(),
        |dialect| format!("SAISPACE_HOOK_DIALECT={dialect} {command}"),
    )
}

/// `PowerShell` and `cmd` share no syntax for a variable, a discarded output
/// or a second command, so only the program and its arguments are left. The
/// drift check that goes before some `Stop` nudges is `sh` only.
fn for_windows(dialect: Option<&str>, command: &str) -> String {
    let verb = if command.contains("sai memory context") {
        "context"
    } else {
        "nudge"
    };
    dialect.map_or_else(
        || format!("sai memory {verb}"),
        |dialect| format!("sai memory {verb} --dialect {dialect}"),
    )
}

/// The `sh` form earlier versions wrote on Windows too, when it is not the one
/// installed here.
pub(crate) fn outdated(dialect: Option<&str>, command: &str) -> Option<String> {
    let before = for_sh(dialect, command);
    (before != installed(dialect, command)).then_some(before)
}

#[cfg(test)]
mod tests {
    use super::{for_sh, for_windows, installed, outdated};

    const STOP: &str =
        "sai drift check --changed 1>&2 || true; sai memory nudge 2>/dev/null || true";

    #[test]
    fn windows_gets_only_a_program_and_its_arguments() {
        for command in ["sai memory context 2>/dev/null || true", STOP] {
            for dialect in [None, Some("cursor")] {
                let hook = for_windows(dialect, command);
                assert!(hook.starts_with("sai memory "), "{hook}");
                assert!(!hook.contains(['=', '|', '>', ';', '/']), "{hook}");
            }
        }
        assert_eq!(
            for_windows(Some("gemini"), "sai memory context 2>/dev/null || true"),
            "sai memory context --dialect gemini"
        );
        assert_eq!(for_windows(None, STOP), "sai memory nudge");
    }

    #[test]
    fn only_windows_has_an_outdated_form() {
        let before = outdated(Some("cursor"), STOP);
        assert_eq!(before.is_some(), cfg!(windows));
        assert_ne!(before, Some(installed(Some("cursor"), STOP)));
        assert!(for_sh(None, STOP).ends_with("|| true"));
    }
}
