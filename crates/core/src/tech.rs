use crate::error::{CoreError, CoreResult};
use crate::models::DetectedTechnology;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

const IGNORED_DIRS: &[&str] = &[
    "node_modules",
    "target",
    ".git",
    "dist",
    "build",
    ".venv",
    "venv",
    "__pycache__",
    ".next",
    "vendor",
];
const MAX_DEPTH: usize = 4;
const MAX_MANIFESTS: usize = 64;
/// How deep the file signals look: a monorepo package still counts, a
/// vendored tree does not.
const MAX_SIGNAL_DEPTH: usize = 3;

/// # Errors
///
/// Returns an error if the path is not a directory or its manifests cannot be read.
pub fn detect_technologies(root: &Path) -> CoreResult<Vec<DetectedTechnology>> {
    if !root.is_dir() {
        return Err(CoreError::Validation(format!(
            "project path is not a directory: {}",
            root.display()
        )));
    }
    let mut manifests = Vec::new();
    collect_manifests(root, 0, &mut manifests);

    let lock_versions = cargo_lock_versions(root);
    let mut found: BTreeMap<(String, String), DetectedTechnology> = BTreeMap::new();

    for manifest in manifests {
        let Some(file_name) = manifest.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let source = manifest
            .strip_prefix(root)
            .unwrap_or(&manifest)
            .to_string_lossy()
            .into_owned();
        let items = match file_name {
            "package.json" => parse_package_json(&manifest, &source),
            "Cargo.toml" => parse_cargo_toml(&manifest, &source, &lock_versions),
            "pyproject.toml" => parse_pyproject(&manifest, &source),
            "requirements.txt" => parse_requirements(&manifest, &source),
            "go.mod" => parse_go_mod(&manifest, &source),
            _ => Vec::new(),
        };
        for item in items {
            found
                .entry((item.ecosystem.clone(), item.name.clone()))
                .or_insert(item);
        }
    }

    // Manifests say what a project depends on; this says what it is made of,
    // so a folder of source files without a package.json is still readable.
    for item in detect_by_files(root) {
        let known = found
            .values()
            .any(|t| t.name.eq_ignore_ascii_case(&item.name));
        if !known {
            found.insert((item.ecosystem.clone(), item.name.clone()), item);
        }
    }

    Ok(found.into_values().collect())
}

/// Languages and tools visible in the files themselves, without a manifest.
fn detect_by_files(root: &Path) -> Vec<DetectedTechnology> {
    let mut found: BTreeMap<String, DetectedTechnology> = BTreeMap::new();
    let mut pending = vec![(root.to_path_buf(), 0_usize)];
    while let Some((dir, depth)) = pending.pop() {
        if depth > MAX_SIGNAL_DEPTH {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                let visible = !name.starts_with('.') || name == ".github";
                if visible && !IGNORED_DIRS.contains(&name.as_str()) {
                    pending.push((entry.path(), depth + 1));
                }
                continue;
            }
            let source = entry
                .path()
                .strip_prefix(root)
                .unwrap_or(&entry.path())
                .to_string_lossy()
                .replace('\\', "/");
            for (tech, ecosystem) in file_signals(&name, &source) {
                found
                    .entry(tech.to_string())
                    .or_insert_with(|| make(tech, "", ecosystem, &source));
            }
        }
    }
    found.into_values().collect()
}

/// The technology a file name points at, if any.
fn file_signals(name: &str, source: &str) -> Vec<(&'static str, &'static str)> {
    let mut out = Vec::new();
    let stem = name.split('.').next().unwrap_or(name);
    let extension = name.rsplit('.').next().unwrap_or_default();
    let yaml = extension.eq_ignore_ascii_case("yml") || extension.eq_ignore_ascii_case("yaml");
    if yaml && source.contains(".github/workflows/") {
        out.push(("github actions", "tool"));
    }
    match name {
        "cargo.toml" | "cargo.lock" => out.push(("rust", "cargo")),
        "go.mod" | "go.sum" => out.push(("go", "go")),
        "pyproject.toml" | "requirements.txt" | "setup.py" | "poetry.lock" => {
            out.push(("python", "pypi"));
        }
        "composer.json" => out.push(("php", "tool")),
        "gemfile" | "gemfile.lock" => out.push(("ruby", "tool")),
        "pom.xml" | "build.gradle" => out.push(("java", "tool")),
        "dockerfile"
        | "docker-compose.yml"
        | "docker-compose.yaml"
        | "compose.yml"
        | "compose.yaml" => out.push(("docker", "tool")),
        "tsconfig.json" => out.push(("typescript", "npm")),
        "tauri.conf.json" => out.push(("tauri", "tool")),
        _ => {}
    }
    match stem {
        "next.config" => out.push(("next.js", "npm")),
        "vite.config" => out.push(("vite", "npm")),
        "tailwind.config" => out.push(("tailwindcss", "npm")),
        "nuxt.config" => out.push(("nuxt", "npm")),
        "svelte.config" => out.push(("svelte", "npm")),
        _ => {}
    }
    match extension {
        "rs" => out.push(("rust", "cargo")),
        "go" => out.push(("go", "go")),
        "py" => out.push(("python", "pypi")),
        "ts" | "tsx" | "mts" | "cts" => out.push(("typescript", "npm")),
        "js" | "jsx" | "mjs" | "cjs" => out.push(("javascript", "npm")),
        "php" => out.push(("php", "tool")),
        "rb" => out.push(("ruby", "tool")),
        "java" => out.push(("java", "tool")),
        "kt" | "kts" => out.push(("kotlin", "tool")),
        "sql" => out.push(("sql", "tool")),
        "swift" => out.push(("swift", "tool")),
        "html" => out.push(("html", "tool")),
        _ => {}
    }
    out
}

fn collect_manifests(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > MAX_DEPTH || out.len() >= MAX_MANIFESTS {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            if !IGNORED_DIRS.contains(&name.as_str()) && !name.starts_with('.') {
                subdirs.push(path);
            }
        } else if matches!(
            name.as_str(),
            "package.json" | "Cargo.toml" | "pyproject.toml" | "requirements.txt" | "go.mod"
        ) {
            out.push(path);
        }
    }
    subdirs.sort();
    for sub in subdirs {
        collect_manifests(&sub, depth + 1, out);
    }
}

fn make(name: &str, version: &str, ecosystem: &str, source: &str) -> DetectedTechnology {
    let version = version.trim().to_string();
    let docs_url = match (ecosystem, version.is_empty()) {
        ("npm", false) => format!("https://www.npmjs.com/package/{name}/v/{version}"),
        ("npm", true) => format!("https://www.npmjs.com/package/{name}"),
        ("cargo", false) => format!("https://docs.rs/{name}/{version}"),
        ("cargo", true) => format!("https://docs.rs/{name}"),
        ("pypi", false) => format!("https://pypi.org/project/{name}/{version}/"),
        ("pypi", true) => format!("https://pypi.org/project/{name}/"),
        ("go", false) => format!("https://pkg.go.dev/{name}@{version}"),
        ("go", true) => format!("https://pkg.go.dev/{name}"),
        _ => String::new(),
    };
    DetectedTechnology {
        name: name.to_string(),
        version,
        ecosystem: ecosystem.to_string(),
        // Same slash in every platform: the value is shown in the app, the
        // CLI and stack searches.
        source: source.replace('\\', "/"),
        docs_url,
    }
}

/// The first version a range names (`>=18 <21` gives `18`), or nothing for
/// `*`, `latest`, a Git URL or a pnpm `catalog:` entry.
fn clean_range(raw: &str) -> String {
    let version = raw
        .trim()
        .trim_start_matches(['^', '~', '=', '>', '<', 'v', ' ']);
    if !version.starts_with(|c: char| c.is_ascii_digit()) {
        return String::new();
    }
    version
        .split([' ', ',', '|'])
        .next()
        .unwrap_or_default()
        .to_string()
}

fn parse_package_json(path: &Path, source: &str) -> Vec<DetectedTechnology> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut out = Vec::new();
    for key in ["dependencies", "devDependencies"] {
        let Some(map) = json.get(key).and_then(|v| v.as_object()) else {
            continue;
        };
        for (name, range) in map {
            let range = range.as_str().unwrap_or("");
            if range.starts_with("workspace:") || range.starts_with("file:") {
                continue;
            }
            let installed = installed_npm_version(dir, name);
            let version = installed.unwrap_or_else(|| clean_range(range));
            out.push(make(name, &version, "npm", source));
        }
    }
    out.extend(runtimes(&json, dir, source));
    out
}

/// The JavaScript runtime the project declares: `engines`, `packageManager`
/// (`bun@1.3.0`) or a version file next to `package.json`. Only explicit
/// declarations count; `@types/node` alone says nothing about the runtime.
fn runtimes(json: &serde_json::Value, dir: &Path, source: &str) -> Vec<DetectedTechnology> {
    let mut found: Vec<(&str, String, String)> = Vec::new();
    let engines = json.get("engines").and_then(|v| v.as_object());
    for runtime in ["node", "bun", "deno"] {
        if let Some(range) = engines
            .and_then(|e| e.get(runtime))
            .and_then(|v| v.as_str())
        {
            found.push((runtime, clean_range(range), source.to_string()));
        }
    }
    if let Some((manager, version)) = json
        .get("packageManager")
        .and_then(|v| v.as_str())
        .and_then(|pm| pm.split_once('@'))
    {
        let version = version.split('+').next().unwrap_or(version);
        if matches!(manager, "bun" | "pnpm" | "yarn" | "npm") {
            found.push((manager, version.to_string(), source.to_string()));
        }
    }
    if !found.iter().any(|(name, ..)| *name == "node") {
        for file in [".nvmrc", ".node-version"] {
            if let Ok(text) = fs::read_to_string(dir.join(file)) {
                let version = clean_range(text.lines().next().unwrap_or(""));
                if version.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                    let file_source = Path::new(source)
                        .parent()
                        .map(|p| p.join(file))
                        .map_or_else(|| file.to_string(), |p| p.to_string_lossy().into_owned());
                    found.push(("node", version, file_source));
                    break;
                }
            }
        }
    }
    found
        .into_iter()
        .filter(|(_, version, _)| !version.is_empty())
        .map(|(name, version, src)| make(name, &version, "runtime", &src))
        .collect()
}

fn installed_npm_version(dir: &Path, name: &str) -> Option<String> {
    let mut current = Some(dir);
    while let Some(d) = current {
        let candidate = d.join("node_modules").join(name).join("package.json");
        if let Ok(text) = fs::read_to_string(&candidate)
            && let Ok(json) = serde_json::from_str::<serde_json::Value>(&text)
            && let Some(v) = json.get("version").and_then(|v| v.as_str())
        {
            return Some(v.to_string());
        }
        current = d.parent();
    }
    None
}

fn cargo_lock_versions(root: &Path) -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    let Ok(text) = fs::read_to_string(root.join("Cargo.lock")) else {
        return map;
    };
    let Ok(value) = text.parse::<toml::Table>() else {
        return map;
    };
    if let Some(packages) = value.get("package").and_then(|p| p.as_array()) {
        for pkg in packages {
            if let (Some(name), Some(version)) = (
                pkg.get("name").and_then(|v| v.as_str()),
                pkg.get("version").and_then(|v| v.as_str()),
            ) {
                map.entry(name.to_string())
                    .or_default()
                    .push(version.to_string());
            }
        }
    }
    map
}

/// The locked version a declared range resolves to. A lock file often holds
/// several versions of a crate; the first one is the oldest, not the one used.
fn locked_version<'a>(versions: &'a [String], declared: &str) -> Option<&'a String> {
    let compatible = |version: &str| {
        let major = declared.split('.').next().unwrap_or_default();
        let prefix = match (major, declared.split('.').nth(1)) {
            ("0", Some(minor)) => format!("0.{minor}"),
            _ => major.to_string(),
        };
        version == prefix || version.starts_with(&format!("{prefix}."))
    };
    versions
        .iter()
        .rev()
        .find(|version| !declared.is_empty() && compatible(version))
        .or_else(|| versions.last())
}

fn parse_cargo_toml(
    path: &Path,
    source: &str,
    lock: &HashMap<String, Vec<String>>,
) -> Vec<DetectedTechnology> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(table) = text.parse::<toml::Table>() else {
        return Vec::new();
    };

    let per_target = table
        .get("target")
        .and_then(|v| v.as_table())
        .into_iter()
        .flat_map(toml::map::Map::values)
        .filter_map(|v| v.as_table());
    let mut sections: Vec<&toml::Table> = Vec::new();
    for owner in std::iter::once(&table).chain(per_target) {
        for key in ["dependencies", "dev-dependencies", "build-dependencies"] {
            if let Some(t) = owner.get(key).and_then(|v| v.as_table()) {
                sections.push(t);
            }
        }
    }
    // First, so a member's `workspace = true` never hides the declared range.
    if let Some(t) = table
        .get("workspace")
        .and_then(|w| w.get("dependencies"))
        .and_then(|v| v.as_table())
    {
        sections.insert(0, t);
    }

    let mut out = Vec::new();
    for section in sections {
        for (name, spec) in section {
            let (declared, is_path) = match spec {
                toml::Value::String(s) => (s.clone(), false),
                toml::Value::Table(t) => (
                    t.get("version")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    t.contains_key("path"),
                ),
                _ => (String::new(), false),
            };
            if is_path {
                continue;
            }
            // `alias = { package = "real" }` depends on `real`.
            let name = spec
                .get("package")
                .and_then(toml::Value::as_str)
                .unwrap_or(name);
            let declared = clean_range(&declared);
            let version = lock
                .get(name)
                .and_then(|versions| locked_version(versions, &declared))
                .cloned()
                .unwrap_or(declared);
            if !version.is_empty() {
                out.push(make(name, &version, "cargo", source));
            }
        }
    }
    out
}

fn split_requirement(line: &str) -> Option<(String, String)> {
    let line = line.split('#').next()?.trim();
    if line.is_empty() || line.starts_with('-') {
        return None;
    }
    let idx = line
        .find(['=', '>', '<', '~', '!', ' ', '[', ';', '@'])
        .unwrap_or(line.len());
    let name = line[..idx].trim();
    if name.is_empty() || name.contains(['/', ':']) {
        return None;
    }
    // `uvicorn[standard]>=0.1`: the extras are not part of the version.
    let rest = match line[idx..].strip_prefix('[') {
        Some(extras) => extras.split_once(']').map_or("", |(_, rest)| rest),
        None => &line[idx..],
    };
    let range = rest.split(';').next().unwrap_or_default().trim();
    let version = clean_range(range.trim_start_matches(['!', '~', '=', '>', '<', ' ']));
    Some((name.to_string(), version))
}

fn parse_requirements(path: &Path, source: &str) -> Vec<DetectedTechnology> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(split_requirement)
        .map(|(name, version)| make(&name, &version, "pypi", source))
        .collect()
}

fn parse_pyproject(path: &Path, source: &str) -> Vec<DetectedTechnology> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(table) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(deps) = table
        .get("project")
        .and_then(|p| p.get("dependencies"))
        .and_then(|d| d.as_array())
    {
        for dep in deps.iter().filter_map(|d| d.as_str()) {
            if let Some((name, version)) = split_requirement(dep) {
                out.push(make(&name, &version, "pypi", source));
            }
        }
    }
    if let Some(deps) = table
        .get("tool")
        .and_then(|t| t.get("poetry"))
        .and_then(|p| p.get("dependencies"))
        .and_then(|d| d.as_table())
    {
        for (name, spec) in deps {
            if name == "python" {
                continue;
            }
            let declared = match spec {
                toml::Value::String(s) => s.clone(),
                toml::Value::Table(t) => t
                    .get("version")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                _ => String::new(),
            };
            let version = clean_range(&declared);
            if !version.is_empty() {
                out.push(make(name, &version, "pypi", source));
            }
        }
    }
    out
}

fn parse_go_mod(path: &Path, source: &str) -> Vec<DetectedTechnology> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut in_block = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("require (") {
            in_block = true;
            continue;
        }
        if in_block && line == ")" {
            in_block = false;
            continue;
        }
        let spec = if in_block {
            Some(line)
        } else {
            line.strip_prefix("require ")
        };
        if let Some(spec) = spec {
            let spec = spec.split("//").next().unwrap_or("").trim();
            let mut parts = spec.split_whitespace();
            if let (Some(name), Some(version)) = (parts.next(), parts.next()) {
                out.push(make(name, version.trim_start_matches('v'), "go", source));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_npm_and_cargo_with_lock_versions() {
        let dir = std::env::temp_dir().join(format!("saispace-tech-{}", uuid::Uuid::now_v7()));
        fs::create_dir_all(dir.join("app")).unwrap();
        fs::write(
            dir.join("app/package.json"),
            r#"{"dependencies":{"react":"^19.0.0"},"devDependencies":{"vite":"~5.1.0"}}"#,
        )
        .unwrap();
        fs::write(
            dir.join("Cargo.toml"),
            "[dependencies]\nserde = \"1.0\"\nlocal = { path = \"../x\" }\n",
        )
        .unwrap();
        fs::write(
            dir.join("Cargo.lock"),
            "[[package]]\nname = \"serde\"\nversion = \"1.0.228\"\n",
        )
        .unwrap();

        let found = detect_technologies(&dir).unwrap();
        let get = |n: &str| {
            found
                .iter()
                .find(|t| t.name == n)
                .map(|t| t.version.clone())
        };
        assert_eq!(get("react").as_deref(), Some("19.0.0"));
        assert_eq!(get("vite").as_deref(), Some("5.1.0"));
        assert_eq!(get("serde").as_deref(), Some("1.0.228"));
        assert!(get("local").is_none());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn detects_declared_runtimes() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("package.json"),
            r#"{"engines":{"node":">=22.4"},"packageManager":"bun@1.3.2+sha512.abc","devDependencies":{"@types/node":"^24.0.0"}}"#,
        )
        .expect("write");
        let techs = detect_technologies(dir.path()).expect("detect");
        let find = |n: &str| {
            techs
                .iter()
                .find(|t| t.name == n)
                .map(|t| t.version.as_str())
        };
        assert_eq!(find("node"), Some("22.4"));
        assert_eq!(find("bun"), Some("1.3.2"));
    }

    #[test]
    fn detects_languages_from_files_without_manifests() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("src")).expect("mkdir");
        std::fs::create_dir_all(dir.path().join(".github/workflows")).expect("mkdir");
        std::fs::write(dir.path().join("src/main.rs"), "fn main() {}").expect("write");
        std::fs::write(dir.path().join("src/app.ts"), "export {}").expect("write");
        std::fs::write(dir.path().join("Dockerfile"), "FROM scratch").expect("write");
        std::fs::write(dir.path().join(".github/workflows/ci.yml"), "on: push").expect("write");

        let techs = detect_technologies(dir.path()).expect("detect");
        let has = |n: &str| techs.iter().any(|t| t.name == n);
        assert!(has("rust"), "{techs:?}");
        assert!(has("typescript"), "{techs:?}");
        assert!(has("docker"), "{techs:?}");
        assert!(has("github actions"), "{techs:?}");
        let rust = techs.iter().find(|t| t.name == "rust").expect("rust");
        assert_eq!(rust.version, "");
        assert_eq!(rust.source, "src/main.rs");
    }

    #[test]
    fn manifests_win_over_file_signals() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"x\"\n").expect("write");
        std::fs::write(dir.path().join("main.rs"), "fn main() {}").expect("write");
        let techs = detect_technologies(dir.path()).expect("detect");
        assert_eq!(
            techs.iter().filter(|t| t.name == "rust").count(),
            1,
            "{techs:?}"
        );
    }

    #[test]
    fn reads_nvmrc_when_engines_are_missing() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("package.json"), r#"{"dependencies":{}}"#).expect("write");
        std::fs::write(dir.path().join(".nvmrc"), "v20.11.1\n").expect("write");
        let techs = detect_technologies(dir.path()).expect("detect");
        let node = techs.iter().find(|t| t.name == "node").expect("node");
        assert_eq!(node.version, "20.11.1");
        assert_eq!(node.ecosystem, "runtime");
        assert_eq!(node.source, ".nvmrc");
    }

    #[test]
    fn rejects_missing_directory() {
        let missing =
            std::env::temp_dir().join(format!("saispace-missing-{}", uuid::Uuid::now_v7()));
        assert!(matches!(
            detect_technologies(&missing),
            Err(CoreError::Validation(_))
        ));
    }

    #[test]
    fn parses_requirements_lines() {
        assert_eq!(
            split_requirement("requests==2.31.0 # http"),
            Some(("requests".into(), "2.31.0".into()))
        );
        assert_eq!(split_requirement("-r other.txt"), None);
    }

    #[test]
    fn renamed_and_per_target_cargo_dependencies_are_the_real_crates() {
        let dir = std::env::temp_dir().join(format!("saispace-tech-{}", uuid::Uuid::now_v7()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("Cargo.toml"),
            "[dependencies]\nhttp = { package = \"http-body\", version = \"1.0\" }\n[target.'cfg(unix)'.dependencies]\nlibc = \"0.2\"\n",
        )
        .unwrap();

        let found = detect_technologies(&dir).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        let names: Vec<&str> = found.iter().map(|t| t.name.as_str()).collect();
        assert!(names.contains(&"http-body"), "{names:?}");
        assert!(names.contains(&"libc"), "{names:?}");
    }
}
