//! `sai tui`: launches the terminal browser on the default database.

use crate::{CliError, CliResult};
use saispace_core::default_db_path;
use saispace_tui::app::Lang;
use std::io::IsTerminal as _;

/// Options of `sai tui`.
#[derive(Debug, clap::Args)]
pub struct TuiArgs {
    #[arg(
        long,
        value_name = "en|es",
        help = "Interface language (English by default; SAISPACE_LANG also works)"
    )]
    lang: Option<String>,
}

impl TuiArgs {
    fn language_with_env(&self, env_lang: Option<&str>) -> CliResult<Lang> {
        if let Some(value) = self.lang.as_deref() {
            return Lang::parse(value).ok_or_else(|| {
                CliError::Usage(format!("unknown language {value:?}; use en or es"))
            });
        }
        Ok(env_lang
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .and_then(Lang::parse)
            .unwrap_or(Lang::En))
    }

    fn language(&self) -> CliResult<Lang> {
        self.language_with_env(std::env::var("SAISPACE_LANG").ok().as_deref())
    }
}

/// # Errors
///
/// Returns an error if the language is unknown, the database cannot be read
/// or the terminal fails.
pub fn run(args: &TuiArgs) -> CliResult<()> {
    // Without a terminal the raw error is "No such device or address"; say
    // what the command needs instead.
    // It reads keys from stdin and draws on stdout: a redirected stream on
    // either side leaves the user without an interface.
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err(CliError::Usage(
            "sai tui needs an interactive terminal: run it in a terminal, not in a pipe or CI"
                .to_string(),
        ));
    }
    let lang = args.language()?;
    saispace_tui::run_with_lang(
        saispace_tui::DoctorTarget {
            db_path: default_db_path()?,
            version: crate::VERSION.to_string(),
            cwd: std::env::current_dir()?,
            home: saispace_core::home_dir(),
        },
        lang,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_lang_errors_when_unknown_while_env_falls_back() {
        let ok_flag = TuiArgs {
            lang: Some("es".into()),
        };
        assert_eq!(ok_flag.language_with_env(Some("fr")).unwrap(), Lang::Es);

        let bad_flag = TuiArgs {
            lang: Some("fr".into()),
        };
        assert!(bad_flag.language_with_env(None).is_err());

        let none = TuiArgs { lang: None };
        assert_eq!(none.language_with_env(None).unwrap(), Lang::En);
        assert_eq!(none.language_with_env(Some("")).unwrap(), Lang::En);
        assert_eq!(
            none.language_with_env(Some("es_ES.UTF-8")).unwrap(),
            Lang::Es
        );
        assert_eq!(none.language_with_env(Some("unknown")).unwrap(), Lang::En);
    }
}
