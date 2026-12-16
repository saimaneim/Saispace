//! The command line is a contract: adding commands, flags and aliases is
//! allowed, but a rename, removal or a newly required argument must be an
//! explicit snapshot update. Help text is left out on purpose: wording may
//! change freely.

use super::Cli;
use clap::{Arg, ArgAction, Command, CommandFactory};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

fn snapshot_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/snapshots/cli_commands.json")
}

fn arg_contract(arg: &Arg) -> Value {
    let mut aliases: Vec<String> = arg
        .get_all_aliases()
        .unwrap_or_default()
        .into_iter()
        .map(str::to_string)
        .collect();
    aliases.sort_unstable();
    let possible: Vec<String> = arg
        .get_possible_values()
        .iter()
        .map(|value| value.get_name().to_string())
        .collect();
    json!({
        "id": arg.get_id().as_str(),
        "long": arg.get_long(),
        "short": arg.get_short().map(String::from),
        "aliases": aliases,
        "positional": arg.is_positional(),
        "required": arg.is_required_set(),
        "takes_value": !matches!(
            arg.get_action(),
            ArgAction::SetTrue | ArgAction::SetFalse | ArgAction::Count | ArgAction::Help
                | ArgAction::HelpShort | ArgAction::HelpLong | ArgAction::Version
        ),
        "multiple": matches!(arg.get_action(), ArgAction::Append),
        "possible_values": possible,
        "hidden": arg.is_hide_set(),
    })
}

fn collect(command: &Command, path: &str, out: &mut Vec<Value>) {
    let mut aliases: Vec<&str> = command.get_all_aliases().collect();
    aliases.sort_unstable();
    let args: Vec<Value> = command
        .get_arguments()
        .filter(|arg| !matches!(arg.get_id().as_str(), "help" | "version"))
        .map(arg_contract)
        .collect();
    out.push(json!({
        "command": path,
        "aliases": aliases,
        "hidden": command.is_hide_set(),
        "args": args,
    }));
    let mut subcommands: Vec<&Command> = command
        .get_subcommands()
        .filter(|sub| sub.get_name() != "help")
        .collect();
    subcommands.sort_by_key(|sub| sub.get_name());
    for sub in subcommands {
        collect(sub, &format!("{path} {}", sub.get_name()), out);
    }
}

fn contract() -> Value {
    let mut commands = Vec::new();
    collect(&Cli::command(), "sai", &mut commands);
    Value::Array(commands)
}

#[test]
fn cli_contract_snapshot() -> Result<(), Box<dyn std::error::Error>> {
    let actual = contract();
    let path = snapshot_path();
    if std::env::var_os("SAISPACE_UPDATE_CLI_SNAPSHOT").is_some() {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_string_pretty(&actual)?;
        fs::write(&path, format!("{text}\n"))?;
        return Ok(());
    }

    let expected: Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
    assert_eq!(
        actual, expected,
        "CLI commands or flags changed. If the change is additive and intended, \
         regenerate with SAISPACE_UPDATE_CLI_SNAPSHOT=1 cargo test -p saispace-cli \
         --bin sai cli_contract"
    );
    Ok(())
}
