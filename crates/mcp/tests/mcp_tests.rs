use rmcp::model::{CallToolRequestParams, ClientConfig};
use rmcp::{ClientHandler, ServiceExt};
use saispace_core::Db;
use saispace_core::{MemoryKind, SaveMemoryInput};
use saispace_mcp::SaiSpaceServer;
use serde_json::json;

#[derive(Default)]
struct TestClientHandler;

impl ClientHandler for TestClientHandler {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::default()
    }
}

async fn setup_test_server() -> SaiSpaceServer {
    let db = Db::connect_in_memory()
        .await
        .expect("in-memory db connection failed");
    db.migrate().await.expect("migrations failed");
    SaiSpaceServer::new(db, "test-agent".to_string())
}

async fn connect(
    server: SaiSpaceServer,
) -> (
    rmcp::service::RunningService<rmcp::RoleClient, TestClientHandler>,
    tokio::task::JoinHandle<()>,
) {
    let (server_transport, client_transport) = tokio::io::duplex(4096);

    let server_task = tokio::spawn(async move {
        server
            .serve(server_transport)
            .await
            .expect("server start failed")
            .waiting()
            .await
            .expect("server waiting failed");
    });

    let client = TestClientHandler
        .serve(client_transport)
        .await
        .expect("client connect failed");
    (client, server_task)
}

/// Arrays the server omits when empty (to save tokens) read as empty.
fn list(value: &serde_json::Value, key: &str) -> Vec<serde_json::Value> {
    value[key].as_array().cloned().unwrap_or_default()
}

fn text_json(result: &rmcp::model::CallToolResult) -> serde_json::Value {
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.as_str())
        .expect("expected text content");
    serde_json::from_str(text).expect("valid json response")
}

#[tokio::test]
async fn test_server_instructions_describe_memory_protocol() {
    let server = setup_test_server().await;
    let (client, server_task) = connect(server).await;

    let peer_info = client.peer_info().expect("server peer info");
    let instructions = peer_info.instructions.as_deref().expect("instructions");
    assert_ne!(instructions, "");
    assert!(instructions.len() < 1000);
    assert!(instructions.contains("save_memory"));
    for term in [
        "topic_key",
        "get_memory",
        "search_memory",
        "supersedes",
        "preference",
        "bugfix",
        "triggers",
        "session_summary",
    ] {
        assert!(instructions.contains(term), "instructions miss {term}");
    }

    client.cancel().await.expect("cancel client failed");
    let _ = server_task.await;
}

async fn assert_expected_tools(
    client: &rmcp::service::RunningService<rmcp::RoleClient, TestClientHandler>,
) {
    let tools_list = client.list_tools(None).await.expect("list_tools failed");
    // Every session loads this list: keep it within budget.
    let listed = serde_json::to_string(&tools_list.tools).expect("serialize tools");
    assert!(
        listed.len() <= 10_000,
        "tools/list grew to {} bytes",
        listed.len()
    );
    assert!(!listed.contains("$schema"));
    let tool_names: Vec<String> = tools_list
        .tools
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();

    for removed in [
        "update_project_context",
        "list_tasks",
        "sync_project_stack",
        "create_task",
        "update_task",
        "get_active_plan",
        "create_goal",
        "update_goal",
        "complete_task",
        // Still callable, no longer listed.
        "consolidate_memories",
        "doctor",
        "get_project_context",
        "link_memories",
        "list_projects",
        "mem_anchor_status",
        "memory_timeline",
        "register_project",
        "resolve_conflict",
        "tidy_memories",
        "upsert_tech_rule",
    ] {
        assert!(!tool_names.iter().any(|name| name == removed), "{removed}");
    }
    for expected in [
        "search_memory",
        "save_memory",
        "memory_context",
        "get_memory",
        "delete_memory",
    ] {
        assert!(tool_names.iter().any(|name| name == expected));
    }
}

#[tokio::test]
async fn test_tool_listing_and_calls() {
    let server = setup_test_server().await;
    let db = server.db.clone();

    let (client, server_task) = connect(server).await;

    assert_expected_tools(&client).await;

    let register_args = json!({
        "name": "Saispace Core",
        "path": "/dev/saispace"
    })
    .as_object()
    .expect("json object")
    .clone();

    let register_result = client
        .call_tool(CallToolRequestParams::new("register_project").with_arguments(register_args))
        .await
        .expect("call register_project failed");

    assert_eq!(register_result.is_error, Some(false));
    let project_json = text_json(&register_result);
    let project_id = project_json["id"]
        .as_str()
        .expect("project id string")
        .to_string();

    let context_args = json!({
        "project_id": project_id
    })
    .as_object()
    .expect("json object")
    .clone();

    let context_result = client
        .call_tool(CallToolRequestParams::new("get_project_context").with_arguments(context_args))
        .await
        .expect("call get_project_context failed");

    assert_eq!(context_result.is_error, Some(false));
    let ctx_json = text_json(&context_result);
    assert_eq!(ctx_json["project"]["name"], "Saispace Core");
    assert!(ctx_json.get("open_tasks").is_none());

    let activities = db.list_activity(50).await.expect("list_activity failed");
    assert!(activities.len() >= 2);
    assert!(activities.iter().all(|a| matches!(
        &a.actor,
        saispace_core::models::Actor::Agent { name } if name == "test-agent"
    )));

    client.cancel().await.expect("cancel client failed");
    let _ = server_task.await;
}

#[tokio::test]
async fn test_register_project_returns_existing_on_duplicate_path() {
    let server = setup_test_server().await;

    let (client, server_task) = connect(server).await;

    let register = |name: &'static str| {
        CallToolRequestParams::new("register_project").with_arguments(
            json!({ "name": name, "path": "/dev/duplicate-register" })
                .as_object()
                .expect("json object")
                .clone(),
        )
    };

    let first = client
        .call_tool(register("First"))
        .await
        .expect("first register failed");
    assert_eq!(first.is_error, Some(false));
    let first_json = text_json(&first);

    let second = client
        .call_tool(register("Second"))
        .await
        .expect("second register failed");
    assert_eq!(second.is_error, Some(false));
    let second_json = text_json(&second);

    assert_eq!(first_json["id"], second_json["id"]);
    assert_eq!(second_json["name"], "First");

    client.cancel().await.expect("cancel client failed");
    let _ = server_task.await;
}

async fn call(
    client: &rmcp::service::RunningService<rmcp::RoleClient, TestClientHandler>,
    tool: &'static str,
    args: serde_json::Value,
) -> rmcp::model::CallToolResult {
    let arguments = args.as_object().expect("json object").clone();
    client
        .call_tool(CallToolRequestParams::new(tool).with_arguments(arguments))
        .await
        .unwrap_or_else(|e| panic!("call {tool} failed: {e}"))
}

fn write_stack_fixture() -> (std::path::PathBuf, String) {
    let dir = std::env::temp_dir().join(format!("saispace-mcp-it-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    std::fs::write(
        dir.join("Cargo.toml"),
        "[dependencies]\ntauri = \"2\"\nsqlx = \"0.8\"\n",
    )
    .expect("write Cargo.toml");
    std::fs::write(
        dir.join("Cargo.lock"),
        "[[package]]\nname = \"tauri\"\nversion = \"2.12.7\"\n",
    )
    .expect("write Cargo.lock");
    std::fs::write(
        dir.join("package.json"),
        r#"{"dependencies":{"react":"^19.0.0"}}"#,
    )
    .expect("write package.json");
    let path = std::fs::canonicalize(&dir)
        .expect("canonicalize")
        .to_string_lossy()
        .into_owned();
    (dir, path)
}

async fn save_stack_rules(
    client: &rmcp::service::RunningService<rmcp::RoleClient, TestClientHandler>,
) {
    for (technology, version, rule) in [
        (
            "tauri",
            Some("2"),
            "Permissions live in capabilities files.",
        ),
        ("tauri", Some("1"), "Use the allowlist."),
        ("django", None, "Not part of this stack."),
    ] {
        let saved = call(
            client,
            "upsert_tech_rule",
            json!({ "technology": technology, "version": version, "rule": rule }),
        )
        .await;
        assert_eq!(saved.is_error, Some(false));
    }

    let invalid = call(
        client,
        "upsert_tech_rule",
        json!({ "technology": "", "rule": "x" }),
    )
    .await;
    assert_eq!(invalid.is_error, Some(true));
}

#[tokio::test]
async fn test_stack_detection_rules_and_search_flow() {
    let (dir, path) = write_stack_fixture();

    let server = setup_test_server().await;
    let db = server.db.clone();
    let (client, server_task) = connect(server).await;

    let registered = call(
        &client,
        "register_project",
        json!({ "name": "stacked", "path": path }),
    )
    .await;
    assert_eq!(registered.is_error, Some(false));
    let registered_json = text_json(&registered);
    assert_eq!(registered_json["name"], "stacked");
    assert_eq!(registered_json["stack_error"], serde_json::Value::Null);
    let names: Vec<&str> = registered_json["stack"]
        .as_array()
        .expect("stack array")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for expected in ["tauri", "sqlx", "react"] {
        assert!(names.contains(&expected), "missing {expected} in {names:?}");
    }
    let project_id = registered_json["id"].as_str().expect("id").to_string();

    save_stack_rules(&client).await;

    let context = call(
        &client,
        "get_project_context",
        json!({ "project_id": project_id }),
    )
    .await;
    let context_json = text_json(&context);
    // The manifests name tauri, sqlx and react; Cargo.toml itself marks Rust.
    let stack_names: Vec<&str> = context_json["stack"]
        .as_array()
        .expect("stack")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for expected in ["tauri", "sqlx", "react", "rust"] {
        assert!(stack_names.contains(&expected), "{stack_names:?}");
    }
    let rules = context_json["tech_rules"].as_array().expect("rules");
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0]["rule"], "Permissions live in capabilities files.");

    // The context re-detects the stack: no separate sync call.
    std::fs::write(dir.join("package.json"), r#"{"dependencies":{}}"#).expect("rewrite manifest");
    let synced = call(
        &client,
        "get_project_context",
        json!({ "project_id": project_id }),
    )
    .await;
    assert_eq!(synced.is_error, Some(false));
    assert!(
        text_json(&synced)["stack"]
            .as_array()
            .expect("array")
            .iter()
            .all(|t| t["name"] != "react")
    );

    let found = call(
        &client,
        "search_memory",
        json!({ "query": "capabilit", "path": path }),
    )
    .await;
    assert_eq!(found.is_error, Some(false));
    let hits = text_json(&found);
    assert_eq!(hits.as_array().expect("hits").len(), 1);
    assert_eq!(hits[0]["kind"], "tech_rule");

    let bad_query = call(&client, "search_memory", json!({ "query": "  --  " })).await;
    assert_eq!(bad_query.is_error, Some(true));

    let entities: Vec<String> = db
        .list_activity(100)
        .await
        .expect("activity")
        .into_iter()
        .map(|a| format!("{:?}:{:?}", a.action, a.entity))
        .collect();
    for expected in [
        "Update:Stack",
        "Update:TechRule",
        "Read:Search",
        "Read:Project",
    ] {
        assert!(
            entities.iter().any(|e| e == expected),
            "missing activity {expected} in {entities:?}"
        );
    }

    client.cancel().await.expect("cancel client failed");
    let _ = server_task.await;
    let _ = std::fs::remove_dir_all(&dir);
}

async fn assert_duplicate_hint_and_context(
    client: &rmcp::service::RunningService<rmcp::RoleClient, TestClientHandler>,
    project_id: &str,
    first_id: &serde_json::Value,
) {
    let twin = text_json(
        &call(
            client,
            "save_memory",
            json!({ "project_id": project_id, "title": "Auth con tokens", "content": "duplicada", "kind": "decision" }),
        )
        .await,
    );
    assert_eq!(&twin["similar"][0]["id"], first_id);
    // Saved without topic_key, so the hint points at the similar memory's.
    assert_eq!(twin["similar"][0]["topic_key"], "arch-auth");
    let hint = twin["hint"].as_str().expect("hint");
    assert!(hint.contains("\"arch-auth\""), "{hint}");
    let twin_id = twin["id"].as_str().expect("twin id").to_string();
    call(client, "delete_memory", json!({ "id": twin_id })).await;

    let bad_kind = call(
        client,
        "save_memory",
        json!({ "title": "t", "content": "c", "kind": "nope" }),
    )
    .await;
    assert_eq!(bad_kind.is_error, Some(true));

    let context = call(
        client,
        "memory_context",
        json!({ "project_id": project_id }),
    )
    .await;
    let context = text_json(&context);
    assert_eq!(context["project"]["id"], project_id);
    assert_eq!(context["preferences"][0]["title"], "Preferencia");
    assert_eq!(list(&context, "pinned"), Vec::<serde_json::Value>::new());
    let memories = list(&context, "memories");
    assert_eq!(memories.len(), 1);
    // Plain memories are listed by title only: the agent opens what it needs.
    assert_eq!(memories[0]["title"], "Auth");
    assert!(memories[0].get("preview").is_none());

    let pinned_save = call(
        client,
        "save_memory",
        json!({ "project_id": project_id, "title": "Fijada", "content": "Detalle fijado", "pinned": true }),
    )
    .await;
    assert_eq!(pinned_save.is_error, Some(false));
    assert_eq!(text_json(&pinned_save)["pinned"], true);

    let context_pinned = call(
        client,
        "memory_context",
        json!({ "project_id": project_id }),
    )
    .await;
    let context_pinned = text_json(&context_pinned);
    let pinned_items = list(&context_pinned, "pinned");
    assert_eq!(pinned_items.len(), 1);
    assert_eq!(pinned_items[0]["title"], "Fijada");
    assert_eq!(pinned_items[0]["preview"], "Detalle fijado");
}

#[tokio::test]
async fn test_memory_tools_replace_engram_flow() {
    let server = setup_test_server().await;
    let db = server.db.clone();
    let (client, server_task) = connect(server).await;

    let registered = call(
        &client,
        "register_project",
        json!({ "name": "mem-proj", "path": "/dev/mem-proj" }),
    )
    .await;
    let project_id = text_json(&registered)["id"]
        .as_str()
        .expect("id")
        .to_string();

    let first = call(
        &client,
        "save_memory",
        json!({ "project_id": project_id, "title": "Auth", "content": "Cookies firmadas", "kind": "decision", "topic_key": "arch/auth" }),
    )
    .await;
    assert_eq!(first.is_error, Some(false));
    let first_id = text_json(&first)["id"].clone();
    assert!(first_id.is_string());

    let second = call(
        &client,
        "save_memory",
        json!({ "project_id": project_id, "title": "Auth", "content": "Tokens rotativos", "kind": "decision", "topic_key": "arch/auth" }),
    )
    .await;
    let second = text_json(&second);
    assert_eq!(second["id"], first_id);
    assert_eq!(second["action"], "updated");
    assert!(
        list(&second, "similar").is_empty(),
        "an upsert is not its own duplicate"
    );
    assert!(
        second.get("content").is_none(),
        "save does not echo the content back"
    );

    let global = call(
        &client,
        "save_memory",
        json!({ "title": "Preferencia", "content": "Respuestas en español", "kind": "preference", "global": true }),
    )
    .await;
    let global_id = text_json(&global)["id"].as_str().expect("id").to_string();
    let global_memory = text_json(&call(&client, "get_memory", json!({ "id": global_id })).await);
    assert!(global_memory["project"].is_null());

    assert_duplicate_hint_and_context(&client, &project_id, &first_id).await;

    let hits = text_json(
        &call(
            &client,
            "search_memory",
            json!({ "query": "rotativ", "project_id": project_id }),
        )
        .await,
    );
    assert_eq!(hits[0]["kind"], "memory");

    let id = first_id.as_str().expect("id");
    let fetched = call(&client, "get_memory", json!({ "id": id })).await;
    assert_eq!(text_json(&fetched)["content"], "Tokens rotativos");
    assert_eq!(
        call(&client, "delete_memory", json!({ "id": id }))
            .await
            .is_error,
        Some(false)
    );
    assert_eq!(
        call(&client, "get_memory", json!({ "id": id }))
            .await
            .is_error,
        Some(true)
    );

    let activity: Vec<String> = db
        .list_activity(50)
        .await
        .expect("activity")
        .into_iter()
        .map(|a| format!("{:?}:{:?}", a.action, a.entity))
        .collect();
    assert!(activity.iter().any(|a| a == "Create:Memory"));
    assert!(activity.iter().any(|a| a == "Update:Memory"));
    assert!(activity.iter().any(|a| a == "Delete:Memory"));

    client.cancel().await.expect("cancel client failed");
    let _ = server_task.await;
}

async fn register_test_project(
    client: &rmcp::service::RunningService<rmcp::RoleClient, TestClientHandler>,
    name: &str,
    path: &str,
) -> String {
    let result = call(
        client,
        "register_project",
        json!({ "name": name, "path": path }),
    )
    .await;
    assert_eq!(result.is_error, Some(false));
    let json = text_json(&result);
    json["id"].as_str().expect("project id string").to_string()
}

fn assert_project_summary_fields(item: &serde_json::Value, name: &str, path: &str) {
    let raw_id = item["id"].as_str().expect("project id string");
    assert!(uuid::Uuid::parse_str(raw_id).is_ok());
    assert_eq!(item["name"], name);
    assert_eq!(item["path"], path);
    assert_eq!(item["status"], "active");
    assert!(item.get("context_notes").is_none());
    assert!(item["created_at"].is_string());
    assert!(item["updated_at"].is_string());
}

#[tokio::test]
async fn test_list_projects_contract() {
    let server = setup_test_server().await;
    let (client, server_task) = connect(server).await;

    let id_a = register_test_project(&client, "Project Alpha", "/dev/proj-alpha").await;
    let id_b = register_test_project(&client, "Project Beta", "/dev/proj-beta").await;

    let result = call(&client, "list_projects", json!({})).await;
    assert_eq!(result.is_error, Some(false));

    let projects = text_json(&result);
    let list = projects.as_array().expect("array of projects");
    assert!(list.len() >= 2);

    let alpha = list.iter().find(|p| p["id"] == id_a).expect("alpha found");
    assert_project_summary_fields(alpha, "Project Alpha", "/dev/proj-alpha");

    let beta = list.iter().find(|p| p["id"] == id_b).expect("beta found");
    assert_project_summary_fields(beta, "Project Beta", "/dev/proj-beta");

    client.cancel().await.expect("cancel client failed");
    let _ = server_task.await;
}

#[tokio::test]
async fn test_memory_scope_all_and_orphan_isolation() {
    let server = setup_test_server().await;
    let db = server.db.clone();
    let (client, server_task) = connect(server).await;

    let proj_a = register_test_project(&client, "Scope Alpha", "/dev/scope-alpha").await;
    let proj_b = register_test_project(&client, "Scope Beta", "/dev/scope-beta").await;

    call(
        &client,
        "save_memory",
        json!({
            "project_id": proj_a,
            "title": "Alpha Secrets",
            "content": "Redis clustering architecture",
            "kind": "architecture",
            "topic_key": "arch/clustering"
        }),
    )
    .await;

    call(
        &client,
        "save_memory",
        json!({
            "project_id": proj_b,
            "title": "Beta Database",
            "content": "Postgres replication pipeline",
            "kind": "decision",
            "topic_key": "db/replication"
        }),
    )
    .await;

    let scoped_search = text_json(
        &call(
            &client,
            "search_memory",
            json!({ "query": "replication", "project_id": proj_a }),
        )
        .await,
    );
    assert_eq!(scoped_search.as_array().expect("array").len(), 0);

    let all_search = text_json(
        &call(
            &client,
            "search_memory",
            json!({ "query": "replication", "all": true }),
        )
        .await,
    );
    let all_hits = all_search.as_array().expect("array");
    assert_eq!(all_hits.len(), 1);
    assert_eq!(all_hits[0]["title"], "Beta Database");

    db.save_memory(saispace_core::models::SaveMemoryInput {
        project_id: None,
        project_name: Some("UnregisteredExternal".to_string()),
        kind: saispace_core::models::MemoryKind::Note,
        title: "Orphaned Formula".to_string(),
        content: "Proprietary quantum formula 42".to_string(),
        topic_key: Some("secret/quantum".to_string()),
    })
    .await
    .expect("save orphan memory");

    let context =
        text_json(&call(&client, "memory_context", json!({ "project_id": proj_a })).await);
    let memories = list(&context, "memories");
    assert!(memories.iter().all(|m| m["title"] != "Orphaned Formula"));
    let preferences = list(&context, "preferences");
    assert!(preferences.iter().all(|p| p["title"] != "Orphaned Formula"));

    let orphan_search = text_json(
        &call(
            &client,
            "search_memory",
            json!({ "query": "quantum", "project_id": proj_a }),
        )
        .await,
    );
    assert_eq!(orphan_search.as_array().expect("array").len(), 0);

    client.cancel().await.expect("cancel client failed");
    let _ = server_task.await;
}

#[tokio::test]
async fn test_memory_context_path_and_cwd_fallback() {
    let server = setup_test_server().await;
    let (client, server_task) = connect(server).await;

    let temp_registered =
        std::env::temp_dir().join(format!("saispace-mcp-ctx-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&temp_registered).expect("create registered dir");
    let registered_path = std::fs::canonicalize(&temp_registered)
        .expect("canonicalize")
        .to_string_lossy()
        .into_owned();

    let temp_unregistered =
        std::env::temp_dir().join(format!("saispace-mcp-unreg-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&temp_unregistered).expect("create unregistered dir");
    let unregistered_path = std::fs::canonicalize(&temp_unregistered)
        .expect("canonicalize")
        .to_string_lossy()
        .into_owned();

    let proj_id = register_test_project(&client, "Context Proj", &registered_path).await;

    call(
        &client,
        "save_memory",
        json!({
            "project_id": proj_id,
            "title": "Local Context Memory",
            "content": "Specific project details",
            "kind": "note"
        }),
    )
    .await;

    call(
        &client,
        "save_memory",
        json!({
            "title": "Global Preference",
            "content": "Always prefer concise Spanish",
            "kind": "preference",
            "global": true
        }),
    )
    .await;

    let path_context = text_json(
        &call(
            &client,
            "memory_context",
            json!({ "path": registered_path }),
        )
        .await,
    );
    assert_eq!(path_context["project"]["id"], proj_id);
    assert_eq!(list(&path_context, "memories").len(), 1);
    assert_eq!(list(&path_context, "preferences").len(), 1);

    let unreg_context = text_json(
        &call(
            &client,
            "memory_context",
            json!({ "path": unregistered_path }),
        )
        .await,
    );
    assert!(unreg_context["project"].is_null());
    assert_eq!(
        list(&unreg_context, "memories"),
        Vec::<serde_json::Value>::new()
    );
    assert_eq!(list(&unreg_context, "preferences").len(), 1);

    let cwd_fallback_context = text_json(&call(&client, "memory_context", json!({})).await);
    assert_eq!(list(&cwd_fallback_context, "preferences").len(), 1);

    let _ = std::fs::remove_dir_all(&temp_registered);
    let _ = std::fs::remove_dir_all(&temp_unregistered);
    client.cancel().await.expect("cancel client failed");
    let _ = server_task.await;
}

#[tokio::test]
async fn test_save_memory_git_autoregistration_and_root_rejection() {
    let server = setup_test_server().await;
    let db = server.db.clone();
    let (client, server_task) = connect(server).await;

    let temp_repo = std::env::temp_dir().join(format!("saispace-mcp-git-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(temp_repo.join(".git")).expect("create git repo fixture");
    let repo_path = std::fs::canonicalize(&temp_repo)
        .expect("canonicalize")
        .to_string_lossy()
        .into_owned();
    let repo_name = temp_repo
        .file_name()
        .expect("repo file name")
        .to_string_lossy()
        .into_owned();

    let orphan = db
        .save_memory(saispace_core::models::SaveMemoryInput {
            project_id: None,
            project_name: Some(repo_name.clone()),
            kind: saispace_core::models::MemoryKind::Note,
            title: "Pre-existing orphan note".to_string(),
            content: "Content saved before repo was registered".to_string(),
            topic_key: Some("notes/pre".to_string()),
        })
        .await
        .expect("save orphan");

    let saved = call(
        &client,
        "save_memory",
        json!({
            "path": repo_path,
            "title": "Git Architecture",
            "content": "Repository design details",
            "kind": "architecture"
        }),
    )
    .await;
    assert_eq!(saved.is_error, Some(false));
    let saved_json = text_json(&saved);
    let saved_id = db
        .resolve_memory_id(saved_json["id"].as_str().expect("memory id"))
        .await
        .expect("resolve");
    let auto_project_id = db
        .get_memory(saved_id)
        .await
        .expect("saved memory")
        .project_id
        .expect("auto-registered project")
        .to_string();

    let projects = text_json(&call(&client, "list_projects", json!({})).await);
    let auto_project = projects
        .as_array()
        .expect("array")
        .iter()
        .find(|p| p["id"] == auto_project_id)
        .expect("auto-registered project in list_projects");
    assert_eq!(auto_project["name"], repo_name);
    assert_eq!(auto_project["path"], repo_path);

    let linked_orphan = db.get_memory(orphan.id).await.expect("get orphan");
    let parsed_project_id = uuid::Uuid::parse_str(&auto_project_id).expect("uuid");
    assert_eq!(linked_orphan.project_id, Some(parsed_project_id));

    let root_res = call(
        &client,
        "save_memory",
        json!({
            "path": "/",
            "title": "Root Memory",
            "content": "Root forbidden content"
        }),
    )
    .await;
    assert_eq!(root_res.is_error, Some(true));
    let err_msg = root_res
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.as_str())
        .expect("error text");
    assert!(err_msg.contains("no project for this directory"));

    let _ = std::fs::remove_dir_all(&temp_repo);
    client.cancel().await.expect("cancel client failed");
    let _ = server_task.await;
}

async fn save_usage_memory(
    client: &rmcp::service::RunningService<rmcp::RoleClient, TestClientHandler>,
    db: &Db,
    args: serde_json::Value,
) -> (uuid::Uuid, String) {
    let saved = text_json(&call(client, "save_memory", args).await);
    let id_str = saved["id"].as_str().expect("memory id").to_string();
    assert_eq!(id_str.len(), 8, "save returns the short id");
    let id = db.resolve_memory_id(&id_str).await.expect("resolve");
    let memory = db.get_memory(id).await.expect("memory");
    assert_eq!(memory.use_count, 0);
    assert!(memory.last_used_at.is_none());
    (id, id_str)
}

async fn assert_use_count(db: &Db, id: uuid::Uuid, expected: i64) {
    let mem = db.get_memory(id).await.expect("get memory");
    assert_eq!(mem.use_count, expected);
}

#[tokio::test]
async fn test_memory_usage_tracking_on_reads() {
    let server = setup_test_server().await;
    let db = server.db.clone();
    let (client, server_task) = connect(server).await;
    let project_id = register_test_project(&client, "Usage Proj", "/dev/usage-proj").await;

    let (pref_id, _) = save_usage_memory(
        &client,
        &db,
        json!({
            "title": "Estilo código",
            "content": "Evitar unwrap en producción",
            "kind": "preference",
            "global": true
        }),
    )
    .await;
    let (pinned_id, _) = save_usage_memory(
        &client,
        &db,
        json!({
            "project_id": project_id,
            "title": "Invariant clave",
            "content": "Nunca imprimir a stdout en MCP",
            "kind": "pattern",
            "pinned": true
        }),
    )
    .await;
    let (decision_id, decision_id_str) = save_usage_memory(
        &client,
        &db,
        json!({
            "project_id": project_id,
            "title": "Motor caché",
            "content": "Usar SQLite WAL con busy_timeout",
            "kind": "decision"
        }),
    )
    .await;
    let original_updated_at = db
        .get_memory(decision_id)
        .await
        .expect("initial")
        .updated_at;

    let get1 = call(&client, "get_memory", json!({ "id": decision_id_str })).await;
    assert_eq!(get1.is_error, Some(false));
    assert_eq!(text_json(&get1)["title"], "Motor caché");

    let after_get1 = db.get_memory(decision_id).await.expect("after get1");
    assert_eq!(after_get1.use_count, 1);
    assert!(after_get1.last_used_at.is_some());
    assert_eq!(after_get1.updated_at, original_updated_at);

    let get2 = call(&client, "get_memory", json!({ "id": decision_id_str })).await;
    assert_eq!(get2.is_error, Some(false));
    assert_use_count(&db, decision_id, 2).await;

    let search = call(
        &client,
        "search_memory",
        json!({ "query": "busy_timeout", "project_id": project_id }),
    )
    .await;
    assert_eq!(search.is_error, Some(false));
    assert_eq!(text_json(&search).as_array().expect("hits").len(), 1);
    assert_use_count(&db, decision_id, 3).await;
    assert_use_count(&db, pinned_id, 0).await;

    let ctx = call(
        &client,
        "memory_context",
        json!({ "project_id": project_id }),
    )
    .await;
    assert_eq!(ctx.is_error, Some(false));
    // Listing in the session-start index is not a use: only get/search count.
    assert_use_count(&db, decision_id, 3).await;
    assert_use_count(&db, pinned_id, 0).await;
    assert_use_count(&db, pref_id, 0).await;

    let missing = call(
        &client,
        "get_memory",
        json!({ "id": uuid::Uuid::now_v7().to_string() }),
    )
    .await;
    assert_eq!(missing.is_error, Some(true));

    client.cancel().await.expect("cancel client failed");
    let _ = server_task.await;
}

#[tokio::test]
async fn test_links_and_consolidation_over_mcp() {
    let server = setup_test_server().await;
    let (client, server_task) = connect(server).await;
    let project_id = register_test_project(&client, "Graph Proj", "/dev/graph-proj").await;
    let save = |title: &'static str, content: String, topic: Option<&'static str>| {
        let mut args = json!({ "project_id": project_id, "title": title, "content": content, "kind": "decision" });
        if let Some(topic) = topic {
            args["topic_key"] = json!(topic);
        }
        args
    };

    let base = text_json(
        &call(
            &client,
            "save_memory",
            save("Cola de eventos", "SQLite WAL".into(), Some("event-queue")),
        )
        .await,
    );
    let base_id = base["id"].as_str().expect("id").to_string();
    // Mentioning the topic links the new memory to it.
    let fix = text_json(
        &call(
            &client,
            "save_memory",
            save(
                "Bloqueos de escritura",
                "Ver event-queue: busy_timeout".into(),
                None,
            ),
        )
        .await,
    );
    assert_eq!(fix["linked"][0]["id"], base_id);
    let fix_id = fix["id"].as_str().expect("id").to_string();

    let linked = call(
        &client,
        "link_memories",
        json!({ "from": fix_id, "to": base_id, "relation": "depends_on" }),
    )
    .await;
    assert_eq!(text_json(&linked)["added"], true);
    let opened = text_json(&call(&client, "get_memory", json!({ "id": base_id })).await);
    let rels: Vec<String> = list(&opened, "links")
        .iter()
        .filter_map(|l| l["rel"].as_str().map(str::to_string))
        .collect();
    assert!(rels.iter().any(|r| r == "needed_by"), "{opened}");

    let merged = text_json(
        &call(
            &client,
            "consolidate_memories",
            json!({ "ids": [fix_id, base_id], "title": "Cola de eventos con WAL", "content": "SQLite WAL + busy_timeout" }),
        )
        .await,
    );
    assert_eq!(
        merged["id"], base_id,
        "the memory with a topic_key survives"
    );
    assert_eq!(merged["archived"][0], fix_id);

    let archived = text_json(&call(&client, "get_memory", json!({ "id": fix_id })).await);
    assert_eq!(archived["archived_into"], base_id);
    let hits = text_json(
        &call(
            &client,
            "search_memory",
            json!({ "query": "busy_timeout", "project_id": project_id }),
        )
        .await,
    );
    assert_eq!(hits.as_array().expect("hits").len(), 1);
    assert_eq!(hits[0]["id"], base_id);

    client.cancel().await.expect("cancel client failed");
    let _ = server_task.await;
}

#[tokio::test]
async fn test_memory_timeline_lists_recent_decisions() {
    let server = setup_test_server().await;
    let (client, server_task) = connect(server).await;
    let project_id = register_test_project(&client, "Timeline Proj", "/dev/timeline-proj").await;
    let saved = call(
        &client,
        "save_memory",
        json!({ "project_id": project_id, "title": "Usar SQLite", "content": "Local", "kind": "decision" }),
    )
    .await;
    assert_eq!(saved.is_error, Some(false));

    let timeline = text_json(
        &call(
            &client,
            "memory_timeline",
            json!({ "project_id": project_id, "days": 3 }),
        )
        .await,
    );
    let days = timeline.as_array().expect("days");
    assert_eq!(days.len(), 1, "{timeline}");
    assert_eq!(days[0]["items"][0], "decision: Usar SQLite");

    let missing = call(
        &client,
        "memory_timeline",
        json!({ "project_id": uuid::Uuid::new_v4().to_string() }),
    )
    .await;
    assert_eq!(missing.is_error, Some(true));

    client.cancel().await.expect("cancel client failed");
    let _ = server_task.await;
}

#[tokio::test]
async fn test_tidy_memories_lists_conflicts() {
    let server = setup_test_server().await;
    let (client, server_task) = connect(server).await;
    let project_id = register_test_project(&client, "Tidy Conflicts", "/dev/tidy-conflicts").await;
    for title in ["Usar biome para formatear", "No usar biome para formatear"] {
        let saved = call(
            &client,
            "save_memory",
            json!({ "project_id": project_id, "title": title, "content": "Formato.", "kind": "decision" }),
        )
        .await;
        assert_eq!(saved.is_error, Some(false));
    }

    let plan = text_json(
        &call(
            &client,
            "tidy_memories",
            json!({ "project_id": project_id }),
        )
        .await,
    );
    let conflicts = list(&plan, "conflicts");
    assert_eq!(conflicts.len(), 1, "{plan}");
    assert_eq!(conflicts[0]["reason"], "opposite_polarity", "{plan}");
    assert!(list(&plan, "duplicates").is_empty(), "{plan}");

    client.cancel().await.expect("cancel client failed");
    let _ = server_task.await;
}

#[tokio::test]
async fn test_tidy_memories_plans_then_applies() {
    let server = setup_test_server().await;
    let (client, server_task) = connect(server).await;
    let project_id = register_test_project(&client, "Tidy Proj", "/dev/tidy-proj").await;
    for content in ["Lectores concurrentes.", "Y busy_timeout de 5 s."] {
        let saved = call(
            &client,
            "save_memory",
            json!({ "project_id": project_id, "title": "Usar SQLite en modo WAL", "content": content, "kind": "decision" }),
        )
        .await;
        assert_eq!(saved.is_error, Some(false));
    }

    let args = json!({ "project_id": project_id });
    let plan = text_json(&call(&client, "tidy_memories", args.clone()).await);
    assert_eq!(list(&plan, "duplicates").len(), 1, "{plan}");
    assert!(plan.get("applied").is_none());
    let again = text_json(&call(&client, "tidy_memories", args.clone()).await);
    assert_eq!(
        list(&again, "duplicates").len(),
        1,
        "planning changes nothing"
    );

    let mut apply = args.clone();
    apply["apply"] = json!(true);
    let done = text_json(&call(&client, "tidy_memories", apply).await);
    assert_eq!(done["applied"]["merged"], 1, "{done}");
    let after = text_json(&call(&client, "tidy_memories", args).await);
    assert!(list(&after, "duplicates").is_empty(), "{after}");

    client.cancel().await.expect("cancel client failed");
    let _ = server_task.await;
}

async fn rows(db: &Db, sql: &'static str) -> Vec<String> {
    sqlx::query_scalar(sql)
        .fetch_all(db.pool())
        .await
        .expect("snapshot")
}

#[tokio::test]
async fn mem_anchor_status_is_read_only() {
    let server = setup_test_server().await;
    let db = server.db.clone();

    let memory = db
        .save_memory(SaveMemoryInput {
            project_id: None,
            project_name: None,
            kind: MemoryKind::Note,
            title: "read only".to_string(),
            content: "mem_anchor_status must not write".to_string(),
            topic_key: None,
        })
        .await
        .expect("memory");
    sqlx::query(
        "INSERT INTO symbols
         (file_path, lang, kind, qualified_name, start_byte, end_byte, start_line, end_line,
          content_hash, signature_hash, body_hash, last_seen_commit, removed_at)
         VALUES ('src/lib.rs', 'rust', 'function', 'read_only', 0, 10, 1, 1,
                 'c', 's', 'b', 'deadbeef', NULL)",
    )
    .execute(db.pool())
    .await
    .expect("symbol");
    // Insert directly: this fixture has no checkout to verify against.
    sqlx::query(
        "INSERT INTO symbol_anchors
         (memory_id, symbol_id, anchor_kind, anchor_hash, staleness_state, created_at)
         VALUES (?1, 1, 'body', 'b', 'fresh', 'now')",
    )
    .bind(memory.id)
    .execute(db.pool())
    .await
    .expect("anchor");

    let symbols_sql = "SELECT id || '|' || file_path || '|' || qualified_name || '|' ||
                              body_hash || '|' || signature_hash || '|' || COALESCE(removed_at, '')
                       FROM symbols ORDER BY id";
    let anchors_sql = "SELECT id || '|' || hex(memory_id) || '|' || symbol_id || '|' ||
                              anchor_kind || '|' || anchor_hash || '|' || staleness_state
                       FROM symbol_anchors ORDER BY id";
    let file_sql = "SELECT hex(memory_id) || '|' || repo_root || '|' || file_path ||
                           '|' || anchor_commit || '|' || staleness_state
                    FROM memory_anchors ORDER BY memory_id, repo_root, file_path";
    let meta_sql =
        "SELECT file_path || '|' || blob_sha || '|' || parser_version || '|' || parsed_at
                    FROM symbol_parse_meta ORDER BY file_path";
    let before = (
        rows(&db, symbols_sql).await,
        rows(&db, anchors_sql).await,
        rows(&db, file_sql).await,
        rows(&db, meta_sql).await,
    );

    let (client, server_task) = connect(server).await;
    let result = client
        .call_tool(
            CallToolRequestParams::new("mem_anchor_status").with_arguments(
                json!({"memory_id": memory.id.to_string()})
                    .as_object()
                    .expect("object")
                    .clone(),
            ),
        )
        .await
        .expect("call mem_anchor_status");
    assert_eq!(result.is_error, Some(false));
    let body = text_json(&result);
    assert_eq!(body["anchors"].as_array().map(Vec::len), Some(1));
    server_task.abort();

    let after = (
        rows(&db, symbols_sql).await,
        rows(&db, anchors_sql).await,
        rows(&db, file_sql).await,
        rows(&db, meta_sql).await,
    );
    assert_eq!(before, after);
    // write_log does not exist in v0.3.0; when integrity lands, add its
    // snapshot to this test.
}

#[tokio::test]
async fn mem_anchor_status_rejects_an_unknown_memory() {
    let server = setup_test_server().await;
    let (client, server_task) = connect(server).await;
    let result = client
        .call_tool(
            CallToolRequestParams::new("mem_anchor_status").with_arguments(
                json!({"memory_id": uuid::Uuid::new_v4().to_string()})
                    .as_object()
                    .expect("object")
                    .clone(),
            ),
        )
        .await
        .expect("call mem_anchor_status");
    assert_eq!(result.is_error, Some(true));
    server_task.abort();
}

#[tokio::test]
async fn what_a_saved_lesson_forbids_is_blocked() {
    let (client, server_task) = connect(setup_test_server().await).await;
    let tools = client.list_all_tools().await.expect("tools");
    let save = tools
        .iter()
        .find(|t| t.name == "save_memory")
        .expect("save");
    let required = save.input_schema["required"].to_string();
    assert!(
        ["never_run", "never_edit", "never_write"]
            .iter()
            .all(|field| required.contains(field)),
        "the agent has to decide it in every save: {required}"
    );
    let lesson = |never_run: serde_json::Value| json!({ "title": "t", "content": "\u{4e0d}", "kind": "preference", "global": true, "topic_key": "force", "never_run": never_run, "never_edit": [] });
    let saved = text_json(&call(&client, "save_memory", lesson(json!(["git push --force"]))).await);
    let told = saved["guard"].as_str().expect("guard");
    assert!(told.contains("is now blocked"), "{saved}");
    let again = text_json(&call(&client, "save_memory", lesson(json!([]))).await);
    assert!(again.get("guard").is_none(), "{again}");
    let id = saved["id"].as_str().expect("id");
    let kept = text_json(&call(&client, "get_memory", json!({ "id": id })).await);
    let guard = kept["triggers"][0].as_str().expect("trigger");
    assert!(guard.starts_with("cmd:"), "{kept}");

    let too_broad = json!({ "title": "w", "content": "Use `./fetch.sh lan`", "global": true, "never_run": ["./fetch.sh"] });
    let asked = call(&client, "save_memory", too_broad).await;
    assert_eq!(asked.is_error, Some(true), "it would stop the right one");

    let without_kind =
        json!({ "title": "v", "content": "c", "global": true, "never_run": ["git push --mirror"] });
    let saved = text_json(&call(&client, "save_memory", without_kind).await);
    let kept = text_json(&call(&client, "get_memory", json!({ "id": saved["id"] })).await);
    assert_eq!(kept["kind"], "preference");

    let old_client = json!({ "title": "u", "content": "c", "global": true });
    let saved = text_json(&call(&client, "save_memory", old_client).await);
    assert!(
        saved["id"].is_string(),
        "the fields may be missing: {saved}"
    );
    client.cancel().await.expect("cancel");
    server_task.await.expect("server task");
}
