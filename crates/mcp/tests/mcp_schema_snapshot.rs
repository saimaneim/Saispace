//! The MCP surface is a contract: adding tools and fields is allowed, but a
//! rename, removal or type change must be an explicit snapshot update.

use saispace_mcp::SaiSpaceServer;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;

fn snapshot_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/snapshots/mcp_tools.json")
}

#[test]
fn mcp_schema_snapshot() {
    let actual = SaiSpaceServer::tool_contract();
    assert!(actual.is_array(), "tool contract is not a list");

    let path = snapshot_path();
    if std::env::var_os("SAISPACE_UPDATE_MCP_SNAPSHOT").is_some() {
        fs::create_dir_all(path.parent().expect("parent")).expect("snapshot directory");
        let text = serde_json::to_string_pretty(&actual).expect("serialize snapshot");
        fs::write(&path, format!("{text}\n")).expect("write snapshot");
        return;
    }

    let expected: Value = serde_json::from_str(
        &fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("cannot read {}: {err}", path.display())),
    )
    .expect("valid snapshot JSON");

    assert_eq!(
        actual, expected,
        "MCP tool schemas changed. If the change is additive and intended, \
         regenerate with SAISPACE_UPDATE_MCP_SNAPSHOT=1 cargo test -p saispace-mcp \
         --test mcp_schema_snapshot"
    );
}

#[test]
fn tool_names_are_unique_and_complete() {
    let tools = SaiSpaceServer::tool_contract();
    let tools = tools.as_array().expect("array");
    assert_eq!(tools.len(), 13, "unexpected tool count");

    let mut names: Vec<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name"))
        .collect();
    names.sort_unstable();
    let mut unique = names.clone();
    unique.dedup();
    assert_eq!(names, unique, "duplicate tool names");
    assert!(names.contains(&"search_memory"));
    assert!(names.contains(&"save_memory"));
    assert!(names.contains(&"consolidate_memories"));
}
