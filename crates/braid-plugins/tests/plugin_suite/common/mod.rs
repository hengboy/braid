use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use braid_plugins::{
    PluginService, PluginServiceConfig, host_version, load_validated_manifest,
    validate_plugin_directory,
};
use serde_json::{Value, json};

pub fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Braid Test")
        .env("GIT_AUTHOR_EMAIL", "braid@example.test")
        .env("GIT_COMMITTER_NAME", "Braid Test")
        .env("GIT_COMMITTER_EMAIL", "braid@example.test")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap_or_else(|error| panic!("cannot run git {}: {error}", args.join(" ")));
    assert!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// Local Git repository serving a synthetic plugin catalog for integration tests.
#[derive(Clone)]
pub struct PluginRepo {
    pub dir: PathBuf,
    pub url: String,
    pub git_ref: String,
}

impl PluginRepo {
    pub fn new(dir: &Path) -> Self {
        fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q"]);
        git(dir, &["checkout", "-q", "-b", "main"]);
        git(dir, &["config", "user.email", "braid@example.test"]);
        git(dir, &["config", "user.name", "Braid Test"]);
        Self {
            dir: dir.to_path_buf(),
            url: dir.to_string_lossy().to_string(),
            git_ref: "main".to_owned(),
        }
    }

    pub fn write_plugin(
        &self,
        relative: &str,
        manifest: &Value,
        files: &[(&str, &str)],
    ) -> PathBuf {
        let root = if relative.is_empty() {
            self.dir.clone()
        } else {
            self.dir.join(relative)
        };
        write_plugin(&root, manifest, files);
        root
    }

    pub fn commit(&self, message: &str) -> String {
        git(&self.dir, &["add", "-A"]);
        git(&self.dir, &["commit", "-q", "-m", message]);
        self.head()
    }

    pub fn head(&self) -> String {
        git(&self.dir, &["rev-parse", "HEAD"])
    }

    /// Build a release entry matching the committed plugin tree currently at HEAD.
    pub fn release_entry(
        &self,
        relative: &str,
        execution: &str,
        capabilities: &[&str],
        changelog: Option<&str>,
    ) -> Value {
        let root = if relative.is_empty() {
            self.dir.clone()
        } else {
            self.dir.join(relative)
        };
        let report = validate_plugin_directory(&root);
        assert!(
            report.valid,
            "fixture plugin {relative} must validate: {:?}",
            report.checks
        );
        let manifest = load_validated_manifest(&root).expect("fixture manifest");
        let mut release = json!({
            "version": manifest.version,
            "contentHash": report.content_hash.expect("fixture content hash"),
            "commit": self.head(),
            "execution": execution,
            "minimumBraid": "0.1.0",
            "capabilities": capabilities,
        });
        if let Some(changelog) = changelog {
            release["changelog"] = json!(changelog);
        }
        release
    }

    /// Build a release entry with explicit fields, checked against a committed tree.
    #[allow(clippy::too_many_arguments)]
    pub fn release_entry_for(
        &self,
        relative: &str,
        commit: &str,
        version: &str,
        content_hash: &str,
        execution: &str,
        capabilities: &[&str],
        changelog: Option<&str>,
    ) -> Value {
        let root = if relative.is_empty() {
            self.dir.clone()
        } else {
            self.dir.join(relative)
        };
        let _ = validate_plugin_directory(&root);
        let mut release = json!({
            "version": version,
            "contentHash": content_hash,
            "commit": commit,
            "execution": execution,
            "minimumBraid": "0.1.0",
            "capabilities": capabilities,
        });
        if let Some(changelog) = changelog {
            release["changelog"] = json!(changelog);
        }
        release
    }

    #[allow(clippy::too_many_arguments)]
    pub fn catalog_entry(
        &self,
        id: &str,
        name: &str,
        description: &str,
        categories: &[&str],
        official: bool,
        relative: &str,
        releases: Vec<Value>,
    ) -> Value {
        json!({
            "id": id,
            "name": name,
            "description": description,
            "categories": categories,
            "official": official,
            "source": {
                "kind": "git",
                "url": self.url,
                "ref": self.git_ref,
                "path": relative,
            },
            "releases": releases,
        })
    }

    pub fn write_catalog(&self, plugins: Vec<Value>) -> String {
        let catalog = json!({
            "schema": "braid-catalog",
            "catalogVersion": 1,
            "name": "Synthetic Test Catalog",
            "owner": "braid",
            "plugins": plugins,
        });
        write_file(
            &self.dir,
            "braid-catalog.json",
            &serde_json::to_string_pretty(&catalog).unwrap(),
        );
        self.commit("update catalog")
    }

    pub fn config(&self, data_dir: &Path) -> PluginServiceConfig {
        PluginServiceConfig::new(data_dir)
            .with_catalog_source(self.url.clone(), self.git_ref.clone())
            .with_bootstrap_official(false)
    }

    pub async fn service(&self, data_dir: &Path) -> Arc<PluginService> {
        let service = PluginService::prepare(self.config(data_dir))
            .await
            .expect("prepare service");
        service.refresh_catalog().await.expect("refresh catalog");
        service.start().await.expect("start service");
        service
    }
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
            "mcpServers": []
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
            "mcpServers": []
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
        .without_catalog_source()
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
