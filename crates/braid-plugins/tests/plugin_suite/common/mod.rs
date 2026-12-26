use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use braid_plugins::{PluginService, PluginServiceConfig, host_version};
use serde_json::{Value, json};

pub fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root must exist")
}

pub fn official_plugin_dir(name: &str) -> PathBuf {
    workspace_root().join("plugins").join(name)
}

pub fn official_catalog_path() -> PathBuf {
    workspace_root()
        .join("plugins")
        .join("catalog")
        .join("braid-catalog.json")
}

pub fn write_file(root: &Path, relative: &str, content: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

pub fn base_manifest(
    id: &str,
    publisher: &str,
    name: &str,
    version: &str,
    execution: &str,
) -> Value {
    json!({
        "schema": "braid-plugin",
        "id": id,
        "publisher": publisher,
        "name": name,
        "version": version,
        "description": format!("{name} test plugin"),
        "execution": execution,
        "engines": { "braid": format!(">={}", host_version()) },
        "capabilities": [],
        "contributes": {
            "panels": [],
            "settings": [],
            "composerMentions": [],
            "commands": [],
            "mcpServers": [],
            "roles": []
        }
    })
}

pub fn declarative_manifest(id: &str, version: &str) -> Value {
    json!({
        "schema": "braid-plugin",
        "id": id,
        "publisher": "acme",
        "name": format!("Plugin {id}"),
        "version": version,
        "description": "Declarative lifecycle fixture",
        "execution": "declarative",
        "engines": { "braid": format!(">={}", host_version()) },
        "capabilities": ["settings:own"],
        "contributes": {
            "panels": [],
            "settings": [
                {
                    "key": "prefix",
                    "title": "Prompt prefix",
                    "description": "Prefix added to prompts",
                    "type": "string",
                    "default": "hi",
                    "enum": []
                },
                {
                    "key": "max_items",
                    "title": "Maximum items",
                    "description": "Upper bound",
                    "type": "integer",
                    "default": 5,
                    "enum": []
                }
            ],
            "composerMentions": [],
            "commands": [
                { "id": format!("{id}.run"), "title": "Run" }
            ],
            "mcpServers": [],
            "roles": []
        }
    })
}

pub fn write_plugin(root: &Path, manifest: &Value, files: &[(&str, &str)]) {
    fs::create_dir_all(root).unwrap();
    write_file(
        root,
        "braid-plugin.json",
        &serde_json::to_string_pretty(manifest).unwrap(),
    );
    for (relative, content) in files {
        write_file(root, relative, content);
    }
}

pub fn write_declarative_plugin(root: &Path, id: &str, version: &str) -> Value {
    let manifest = declarative_manifest(id, version);
    write_plugin(root, &manifest, &[("README.md", "# Test plugin\n")]);
    manifest
}

pub fn test_config(data_dir: &Path) -> PluginServiceConfig {
    PluginServiceConfig::new(data_dir)
        .with_catalog_paths(Vec::new())
        .with_bootstrap_official(false)
}

pub async fn test_service(data_dir: &Path) -> Arc<PluginService> {
    PluginService::new(test_config(data_dir))
        .await
        .expect("service must start")
}

pub fn archive_directory(source_root: &Path, top_level: Option<&str>, dest: &Path) {
    let file = fs::File::create(dest).unwrap();
    let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut builder = tar::Builder::new(encoder);
    let mut stack = vec![source_root.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in fs::read_dir(&current).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let relative = path.strip_prefix(source_root).unwrap();
                let archive_path = match top_level {
                    Some(prefix) => Path::new(prefix).join(relative),
                    None => relative.to_path_buf(),
                };
                builder.append_path_with_name(&path, &archive_path).unwrap();
            }
        }
    }
    builder.finish().unwrap();
    let encoder = builder.into_inner().unwrap();
    encoder.finish().unwrap();
}
