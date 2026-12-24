use rmcp::model::{CallToolRequestParams, CallToolResult, ClientConfig};
use rmcp::{ClientHandler, ServiceExt};
use saispace_core::Db;
use saispace_mcp::SaiSpaceServer;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Default)]
struct Client;

impl ClientHandler for Client {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::default()
    }
}

async fn call(db: &Db, tool: &'static str, arguments: Value) -> CallToolResult {
    let server = SaiSpaceServer::new(db.clone(), "test-agent".to_string());
    let (near, far) = tokio::io::duplex(65536);
    let task = tokio::spawn(async move {
        let running = server.serve(near).await.expect("server");
        let _ = running.waiting().await;
    });
    let client = Client.serve(far).await.expect("client");
    let params = CallToolRequestParams::new(tool)
        .with_arguments(arguments.as_object().cloned().expect("object"));
    let result = client.call_tool(params).await.expect("call");
    client.cancel().await.expect("cancel");
    let _ = task.await;
    result
}

fn text(result: &CallToolResult) -> String {
    result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map_or_else(String::new, |t| t.text.clone())
}

async fn db() -> Db {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate().await.expect("migrate");
    db
}

fn scratch() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("saispace-mcp-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).expect("scratch");
    dir
}

fn repository(dir: &Path) {
    std::fs::create_dir_all(dir.join(".git")).expect("git");
    std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").expect("head");
}

#[tokio::test]
async fn a_path_that_is_not_a_folder_registers_nothing() {
    let db = db().await;
    let dir = scratch();
    let missing = dir.join("no/such/place");
    let file = dir.join("notes.txt");
    std::fs::write(&file, "x").expect("file");
    for path in [file.as_path(), Path::new("  ")] {
        let registered = call(&db, "register_project", json!({"name": "x", "path": path})).await;
        assert_eq!(registered.is_error, Some(true), "{path:?}");
    }
    let saved = call(
        &db,
        "save_memory",
        json!({"title": "t", "content": "c", "path": missing}),
    )
    .await;
    assert_eq!(saved.is_error, Some(true), "{}", text(&saved));
    assert_eq!(db.list_projects().await.expect("projects"), []);
}

#[tokio::test]
async fn a_folder_inside_a_project_finds_the_project() {
    let db = db().await;
    let dir = scratch();
    let root = dir.join("app");
    repository(&root);
    std::fs::create_dir_all(root.join("src")).expect("src");
    call(
        &db,
        "register_project",
        json!({"name": "app", "path": root}),
    )
    .await;
    let found = call(
        &db,
        "get_project_context",
        json!({"path": root.join("src")}),
    )
    .await;
    assert_ne!(found.is_error, Some(true), "{}", text(&found));
}

#[tokio::test]
async fn a_searched_secret_is_not_kept_in_the_activity_log() {
    let db = db().await;
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    call(&db, "search_memory", json!({"query": token, "all": true})).await;
    let events = db.list_activity(10).await.expect("activity");
    let logged = serde_json::to_string(&events).expect("json");
    assert!(logged.contains("query"), "{logged}");
    assert!(!logged.contains(token), "{logged}");
}
