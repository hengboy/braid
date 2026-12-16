//! Behavior tests for compile-time embedded web assets and the `--web-dist` override.
//!
//! A standalone `braid` binary must serve the SPA and its assets with no `dist/` beside it; an
//! explicit `--web-dist` must take precedence; a compilation that requires embedded assets must
//! fail closed when no `index.html` exists.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use reqwest::StatusCode;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::time::timeout;

/// The CLI binary under test, supplied by Cargo for the `braid` bin target.
fn binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_braid"))
}

/// Copy the binary into a fresh directory so no `dist/` sits beside it.
fn copy_binary_into(dir: &Path) -> PathBuf {
    let copied = dir.join("braid");
    std::fs::copy(env!("CARGO_BIN_EXE_braid"), &copied).expect("copy braid binary");
    copied
}

/// Extract the actual listening address from the startup banner.
fn parse_listening(line: &str) -> Option<String> {
    let rest = line.strip_prefix("braid listening on http://")?.trim();
    (!rest.is_empty()).then(|| rest.to_string())
}

/// Extract a pairing code from a `pairing code: <code>` line.
fn parse_code(line: &str) -> Option<String> {
    let rest = line.strip_prefix("pairing code: ")?.trim();
    (!rest.is_empty()).then(|| rest.to_string())
}

/// The PATH a spawned host resolves its providers on.
///
/// `braid serve` runs provider discovery at startup and the OpenCode adapter starts a real
/// `opencode serve` child for it. These tests stop the host abruptly, so no `Drop` runs and that
/// child would outlive the test. The system directories keep the developer's installed agent CLIs
/// out of reach, so discovery finds nothing to spawn.
fn isolated_path() -> Option<String> {
    #[cfg(unix)]
    {
        Some("/usr/bin:/bin:/usr/sbin:/sbin".to_owned())
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Spawn a copied or canonical `braid` with an isolated HOME, draining stderr and forwarding
/// stdout lines so the banner can be parsed while the pipe stays open.
async fn spawn_serve_from(binary: &Path, home: &Path, args: &[&str]) -> (Child, String, String) {
    let mut command = Command::new(binary);
    command
        .env("HOME", home)
        .arg("serve")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(path) = isolated_path() {
        command.env("PATH", path);
    }
    let mut child = command.spawn().expect("spawn braid serve");

    let stderr = child.stderr.take().expect("stderr pipe");
    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr);
        let mut line = String::new();
        while reader.read_line(&mut line).await.unwrap_or(0) > 0 {
            line.clear();
        }
    });

    let stdout = child.stdout.take().expect("stdout pipe");
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        while reader.read_line(&mut line).await.unwrap_or(0) > 0 {
            if sender.send(line.trim_end().to_string()).is_err() {
                break;
            }
            line.clear();
        }
    });

    let wants_pair = args.contains(&"--pair");
    let mut address = String::new();
    let mut code = String::new();
    loop {
        let line = timeout(Duration::from_secs(15), receiver.recv())
            .await
            .expect("braid serve did not print a startup banner")
            .expect("stdout closed before the startup banner");
        if let Some(found) = parse_listening(&line) {
            address = found;
        }
        if let Some(found) = parse_code(&line) {
            code = found;
        }
        if !address.is_empty() && (!wants_pair || !code.is_empty()) {
            return (child, address, code);
        }
    }
}

async fn spawn_serve(home: &Path, args: &[&str]) -> (Child, String, String) {
    spawn_serve_from(&binary(), home, args).await
}

async fn get(client: &reqwest::Client, url: &str) -> reqwest::Response {
    timeout(Duration::from_secs(10), client.get(url).send())
        .await
        .expect("HTTP GET timed out")
        .expect("HTTP GET")
}

fn content_type(response: &reqwest::Response) -> String {
    response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

/// Pull the first `/assets/...js` reference out of a served SPA index.
fn js_asset_from_index(html: &str) -> String {
    let start = html
        .find("/assets/")
        .expect("the SPA index references an /assets/ path");
    let rest = &html[start..];
    let end = rest
        .find(|c: char| c == '"' || c == '\'' || c.is_whitespace())
        .unwrap_or(rest.len());
    let asset = &rest[..end];
    assert!(
        asset.ends_with(".js"),
        "the SPA index must reference a JavaScript asset: {asset}"
    );
    asset.to_string()
}

/// AC-019: a copied binary with no `dist/` beside it serves the SPA, its JS assets and the
/// client-side route fallback, while unknown `/api/*` paths stay 404.
#[tokio::test]
async fn embedded_dist_serves_spa_without_a_dist_directory() {
    let bindir = tempfile::tempdir().expect("temp binary dir");
    let copied = copy_binary_into(bindir.path());
    assert!(
        !bindir.path().join("dist").exists(),
        "the fixture must not place a dist/ beside the binary"
    );
    let home = tempfile::tempdir().expect("temp HOME");
    let (mut child, address, code) =
        spawn_serve_from(&copied, home.path(), &["--bind", "127.0.0.1:0", "--pair"]).await;
    assert!(!code.is_empty(), "--pair must print a pairing code");

    let client = reqwest::Client::new();
    let root = get(&client, &format!("http://{address}/")).await;
    assert_eq!(
        root.status(),
        StatusCode::OK,
        "the embedded SPA index must be served at / without --web-dist; build the client with `pnpm build` before `cargo test`"
    );
    assert!(
        content_type(&root).contains("text/html"),
        "the index must be served as HTML: {}",
        content_type(&root)
    );
    let index = root.text().await.expect("index body");
    assert!(
        index.to_ascii_lowercase().contains("<html"),
        "the index response must be an HTML document: {index}"
    );

    let spa = get(&client, &format!("http://{address}/projects/demo")).await;
    assert_eq!(
        spa.status(),
        StatusCode::OK,
        "an unknown client route must fall back to the SPA index"
    );
    assert!(
        content_type(&spa).contains("text/html"),
        "the SPA fallback must be served as HTML: {}",
        content_type(&spa)
    );
    assert_eq!(
        spa.text().await.expect("SPA body"),
        index,
        "a client route must return the same SPA index"
    );

    let asset = js_asset_from_index(&index);
    let js = get(&client, &format!("http://{address}{asset}")).await;
    assert_eq!(
        js.status(),
        StatusCode::OK,
        "the referenced embedded asset must be served: {asset}"
    );
    assert!(
        content_type(&js).contains("javascript"),
        "a .js asset must carry a JavaScript MIME type: {}",
        content_type(&js)
    );
    assert!(!js.text().await.expect("JS body").is_empty());

    let unknown = get(&client, &format!("http://{address}/api/unknown")).await;
    assert_eq!(
        unknown.status(),
        StatusCode::NOT_FOUND,
        "the SPA fallback must not swallow unknown /api paths"
    );

    child.kill().await.ok();
}

/// AC-019: an explicit `--web-dist` serves its own index and assets, including the SPA fallback,
/// and unknown `/api/*` paths remain 404.
#[tokio::test]
async fn web_dist_override_wins_over_embedded_assets() {
    let dist = tempfile::tempdir().expect("temp override dist");
    std::fs::create_dir_all(dist.path().join("assets")).expect("create override assets dir");
    std::fs::write(
        dist.path().join("index.html"),
        "<!doctype html><html><head><script type=\"module\" src=\"/assets/app.js\"></script></head>\
         <body>EMBEDDED-OVERRIDE</body></html>",
    )
    .expect("write override index");
    std::fs::write(
        dist.path().join("assets/app.js"),
        "window.override = 'EMBEDDED-OVERRIDE-JS';\n",
    )
    .expect("write override JS");

    let home = tempfile::tempdir().expect("temp HOME");
    let dist_arg = dist.path().to_string_lossy().into_owned();
    let (mut child, address, _) = spawn_serve(
        home.path(),
        &["--bind", "127.0.0.1:0", "--pair", "--web-dist", &dist_arg],
    )
    .await;

    let client = reqwest::Client::new();
    for path in ["/", "/projects/demo"] {
        let response = get(&client, &format!("http://{address}{path}")).await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "the override index must be served at {path}"
        );
        assert!(
            content_type(&response).contains("text/html"),
            "the override index must be HTML: {}",
            content_type(&response)
        );
        assert!(
            response
                .text()
                .await
                .expect("override body")
                .contains("EMBEDDED-OVERRIDE"),
            "{path} must serve the override index, not the embedded assets"
        );
    }

    let js = get(&client, &format!("http://{address}/assets/app.js")).await;
    assert_eq!(
        js.status(),
        StatusCode::OK,
        "the override JS must be served"
    );
    assert!(
        content_type(&js).contains("javascript"),
        "the override JS must carry a JavaScript MIME type: {}",
        content_type(&js)
    );
    assert!(
        js.text()
            .await
            .expect("override JS body")
            .contains("EMBEDDED-OVERRIDE-JS"),
        "the override asset must win over embedded assets"
    );

    let unknown = get(&client, &format!("http://{address}/api/unknown")).await;
    assert_eq!(
        unknown.status(),
        StatusCode::NOT_FOUND,
        "unknown /api paths must stay 404 with an override dist"
    );

    child.kill().await.ok();
}

/// AC-019: requiring embedded assets at compile time fails the build when the selected dist
/// directory has no `index.html`.
#[tokio::test]
async fn require_embedded_dist_fails_compilation_without_index() {
    let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root from the CLI package manifest");
    let embed_dir = tempfile::tempdir().expect("fresh empty embed dir");
    assert!(
        !embed_dir.path().join("index.html").exists(),
        "the embed fixture must be empty"
    );
    // A dedicated target dir under the worktree avoids the outer test build's target lock and
    // leaves the main dist/ and target artifacts untouched.
    let target_dir = workspace_root
        .join("target")
        .join("embedded-dist-require-check");
    let embed_arg = embed_dir.path().to_string_lossy().into_owned();
    let target_arg = target_dir.to_string_lossy().into_owned();

    let output = timeout(
        Duration::from_secs(900),
        Command::new("cargo")
            .arg("build")
            .arg("-p")
            .arg("braid-cli")
            .arg("--locked")
            .current_dir(workspace_root)
            .env("BRAID_REQUIRE_EMBEDDED_WEB_DIST", "1")
            .env("BRAID_EMBED_WEB_DIST_DIR", &embed_arg)
            .env("CARGO_TARGET_DIR", &target_arg)
            // The nested check must not inherit an outer runner's profile overrides, or it would
            // rebuild its dedicated target dir on every switch between test entries.
            .env_remove("CARGO_PROFILE_DEV_DEBUG")
            .output(),
    )
    .await
    .expect("nested cargo build must finish within 900s")
    .expect("spawn nested cargo build");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = format!("{stdout}\n{stderr}");
    assert!(
        !output.status.success(),
        "a required embedded dist without index.html must fail compilation: {combined}"
    );
    let lower = combined.to_ascii_lowercase();
    assert!(
        lower.contains("index.html") || lower.contains("braid_require_embedded_web_dist"),
        "the build error must name the missing index.html or the require variable: {combined}"
    );
}

/// Behavior tests for the `braid tools` CLI: digest-verified local and manifest installs,
/// listing and removal, through the compiled binary with an isolated HOME.
mod cli_tools {
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use sha2::{Digest, Sha256};

    const SAFE_BYTES: &[u8] = b"verified braid tool payload\n";
    const OUTPUT_CAP: usize = 2_000;

    struct Fixture {
        _home: tempfile::TempDir,
        home: PathBuf,
        zip: PathBuf,
        sha256: String,
    }

    fn fixture() -> Fixture {
        let temp = tempfile::tempdir().expect("temp HOME");
        let home = temp.path().to_path_buf();

        let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        archive
            .start_file("safe.txt", options)
            .expect("start safe.txt entry");
        archive.write_all(SAFE_BYTES).expect("write safe.txt entry");
        let bytes = archive.finish().expect("finish zip").into_inner();

        let sha256 = hex::encode(Sha256::digest(&bytes));
        assert_eq!(sha256.len(), 64, "SHA-256 hex must be 64 characters");
        assert!(
            sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
            "SHA-256 hex must be lowercase: {sha256}"
        );

        let zip = home.join("tool.zip");
        std::fs::write(&zip, &bytes).expect("write archive into HOME");

        Fixture {
            _home: temp,
            home,
            zip,
            sha256,
        }
    }

    fn run(home: &Path, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_braid"))
            .env("HOME", home)
            .args(args)
            .output()
            .expect("run braid")
    }

    fn bounded(output: &std::process::Output) -> String {
        let mut text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        if text.chars().count() > OUTPUT_CAP {
            text = text.chars().take(OUTPUT_CAP).collect();
            text.push_str("\n…[truncated]");
        }
        text
    }

    fn listed_ids(output: &std::process::Output) -> Vec<String> {
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter_map(|value| {
                value
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .collect()
    }

    fn tool_dir(home: &Path, id: &str) -> PathBuf {
        home.join(".braid").join("tools").join(id)
    }

    fn install_local(fix: &Fixture, id: &str) -> std::process::Output {
        let file = fix.zip.to_string_lossy().into_owned();
        run(
            &fix.home,
            &[
                "tools",
                "install",
                id,
                "--file",
                &file,
                "--sha256",
                &fix.sha256,
            ],
        )
    }

    #[test]
    fn local_file_install_verifies_digest_and_lists() {
        let fix = fixture();
        let installed = install_local(&fix, "local-tool");
        assert!(
            installed.status.success(),
            "local install must exit 0: {}",
            bounded(&installed)
        );

        let safe = tool_dir(&fix.home, "local-tool").join("safe.txt");
        assert_eq!(
            std::fs::read(&safe).expect("installed safe.txt"),
            SAFE_BYTES,
            "the installed file must carry the verified archive bytes"
        );

        let list = run(&fix.home, &["tools", "list"]);
        assert!(
            list.status.success(),
            "tools list must exit 0: {}",
            bounded(&list)
        );
        let ids = listed_ids(&list);
        assert!(
            ids.iter().any(|id| id == "local-tool"),
            "tools list must include local-tool as a JSON line: {}",
            bounded(&list)
        );
    }

    #[test]
    fn manifest_install_lists_every_installed_tool() {
        let fix = fixture();
        let local = install_local(&fix, "local-tool");
        assert!(
            local.status.success(),
            "setup install must exit 0: {}",
            bounded(&local)
        );

        let url = format!("file://{}", fix.zip.display());
        let manifest = serde_json::json!({
            "tools": [{
                "id": "manifest-tool",
                "version": "1.0.0",
                "url": url,
                "sha256": fix.sha256,
            }]
        })
        .to_string();
        let manifest_path = fix.home.join("manifest.json");
        std::fs::write(&manifest_path, manifest).expect("write manifest into HOME");
        let manifest_arg = manifest_path.to_string_lossy().into_owned();

        let installed = run(
            &fix.home,
            &[
                "tools",
                "install",
                "manifest-tool",
                "--manifest",
                &manifest_arg,
            ],
        );
        assert!(
            installed.status.success(),
            "manifest install must exit 0: {}",
            bounded(&installed)
        );
        assert!(
            tool_dir(&fix.home, "manifest-tool")
                .join("safe.txt")
                .exists(),
            "the manifest tool must be installed under its id: {}",
            bounded(&installed)
        );

        let list = run(&fix.home, &["tools", "list"]);
        assert!(
            list.status.success(),
            "tools list must exit 0: {}",
            bounded(&list)
        );
        let ids = listed_ids(&list);
        for expected in ["local-tool", "manifest-tool"] {
            assert!(
                ids.iter().any(|id| id == expected),
                "tools list must include {expected}: {}",
                bounded(&list)
            );
        }
    }

    #[test]
    fn remove_deletes_tool_and_rejects_second_removal() {
        let fix = fixture();
        let installed = install_local(&fix, "local-tool");
        assert!(
            installed.status.success(),
            "setup install must exit 0: {}",
            bounded(&installed)
        );

        let removed = run(&fix.home, &["tools", "remove", "local-tool"]);
        assert!(
            removed.status.success(),
            "remove must exit 0: {}",
            bounded(&removed)
        );
        assert!(
            !tool_dir(&fix.home, "local-tool").exists(),
            "remove must delete the tool directory"
        );

        let list = run(&fix.home, &["tools", "list"]);
        assert!(
            list.status.success(),
            "tools list must exit 0: {}",
            bounded(&list)
        );
        assert!(
            !listed_ids(&list).iter().any(|id| id == "local-tool"),
            "a removed tool must not be listed: {}",
            bounded(&list)
        );

        let again = run(&fix.home, &["tools", "remove", "local-tool"]);
        assert!(
            !again.status.success(),
            "removing an absent tool must exit non-zero: {}",
            bounded(&again)
        );
    }

    #[test]
    fn mismatched_digest_is_rejected_without_residue() {
        let fix = fixture();
        let mut wrong = fix.sha256[1..].to_string();
        let first = fix.sha256.as_bytes()[0] as char;
        wrong.insert(0, if first == '0' { '1' } else { '0' });
        assert_eq!(wrong.len(), 64, "the tampered digest stays 64 characters");
        assert_ne!(wrong, fix.sha256);

        let file = fix.zip.to_string_lossy().into_owned();
        let attempted = run(
            &fix.home,
            &[
                "tools",
                "install",
                "local-tool",
                "--file",
                &file,
                "--sha256",
                &wrong,
            ],
        );
        assert!(
            !attempted.status.success(),
            "a mismatched digest must exit non-zero: {}",
            bounded(&attempted)
        );
        assert!(
            !tool_dir(&fix.home, "local-tool").exists(),
            "a rejected install must leave no tool directory"
        );
    }

    #[test]
    fn missing_digest_or_source_is_rejected() {
        let fix = fixture();
        let file = fix.zip.to_string_lossy().into_owned();

        let no_hash = run(
            &fix.home,
            &["tools", "install", "missing-hash-tool", "--file", &file],
        );
        assert!(
            !no_hash.status.success(),
            "--file without --sha256 must exit non-zero: {}",
            bounded(&no_hash)
        );
        assert!(
            !bounded(&no_hash).trim().is_empty(),
            "the failure must explain the missing argument"
        );
        assert!(
            !tool_dir(&fix.home, "missing-hash-tool").exists(),
            "a refused install must not create a tool directory"
        );

        let no_source = run(&fix.home, &["tools", "install", "missing-source-tool"]);
        assert!(
            !no_source.status.success(),
            "an install with neither --file nor --manifest must exit non-zero: {}",
            bounded(&no_source)
        );
        assert!(
            !tool_dir(&fix.home, "missing-source-tool").exists(),
            "a refused install must not create a tool directory"
        );
    }
}

/// Loopback-only local-embedded host wiring through the compiled CLI binary.
mod local_embedded_host {
    use std::path::Path;
    use std::process::Stdio;
    use std::time::Duration;

    use reqwest::StatusCode;
    use reqwest::header::CONTENT_DISPOSITION;
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::process::{Child, Command};
    use tokio::time::timeout;

    use super::{binary, get, spawn_serve};

    const STARTUP: Duration = Duration::from_secs(15);
    const RPC: Duration = Duration::from_secs(10);

    async fn stop(mut child: Child) {
        child.kill().await.ok();
        child.wait().await.ok();
    }

    fn write_allowed_root(home: &Path, project_root: &Path) {
        let dir = home.join(".braid");
        std::fs::create_dir_all(&dir).expect("create isolated data dir");
        std::fs::write(
            dir.join("config.toml"),
            format!("allowed_project_roots = [\"{}\"]\n", project_root.display()),
        )
        .expect("write allowed_project_roots");
    }

    async fn redeem(client: &reqwest::Client, address: &str, code: &str) -> reqwest::Response {
        timeout(
            RPC,
            client
                .post(format!("http://{address}/api/auth/pair"))
                .json(&json!({ "pairing_code": code }))
                .send(),
        )
        .await
        .expect("pairing request timed out")
        .expect("pairing request")
    }

    async fn redeem_token(client: &reqwest::Client, address: &str, code: &str) -> String {
        let response = redeem(client, address, code).await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "a fresh pairing code must redeem once"
        );
        let body: Value = response.json().await.expect("pairing response");
        body.get("token")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .expect("pairing response carries a token")
    }

    async fn ws_connect(address: &str, token: &str) -> TcpStream {
        let mut stream = timeout(STARTUP, TcpStream::connect(address))
            .await
            .expect("ws connect timed out")
            .expect("ws connect");
        let request = format!(
            "GET /ws/rpc HTTP/1.1\r\nHost: {address}\r\nOrigin: http://{address}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Protocol: braid.v1, auth.{token}\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .await
            .expect("ws handshake write");
        let mut bytes = Vec::new();
        let mut one = [0u8; 1];
        loop {
            timeout(RPC, stream.read_exact(&mut one))
                .await
                .expect("ws handshake read timed out")
                .expect("ws handshake read");
            bytes.push(one[0]);
            if bytes.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        let banner = String::from_utf8_lossy(&bytes);
        assert!(
            banner.starts_with("HTTP/1.1 101"),
            "ws upgrade failed: {banner}"
        );
        stream
    }

    async fn ws_send(stream: &mut TcpStream, value: &Value) {
        let payload = serde_json::to_vec(value).expect("rpc encode");
        let mut frame = Vec::with_capacity(payload.len() + 10);
        frame.push(0x81);
        match payload.len() {
            0..=125 => frame.push(0x80 | payload.len() as u8),
            126..=65535 => {
                frame.push(0x80 | 126);
                frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
            }
            _ => {
                frame.push(0x80 | 127);
                frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
            }
        }
        frame.extend_from_slice(&[0u8; 4]);
        frame.extend_from_slice(&payload);
        stream.write_all(&frame).await.expect("ws frame write");
    }

    async fn ws_read(stream: &mut TcpStream) -> Value {
        loop {
            let mut head = [0u8; 2];
            stream.read_exact(&mut head).await.expect("ws frame header");
            let opcode = head[0] & 0x0f;
            let masked = head[1] & 0x80 != 0;
            let mut len = (head[1] & 0x7f) as u64;
            if len == 126 {
                let mut ext = [0u8; 2];
                stream.read_exact(&mut ext).await.expect("ws length");
                len = u16::from_be_bytes(ext) as u64;
            } else if len == 127 {
                let mut ext = [0u8; 8];
                stream.read_exact(&mut ext).await.expect("ws length");
                len = u64::from_be_bytes(ext);
            }
            let mask = if masked {
                let mut bytes = [0u8; 4];
                stream.read_exact(&mut bytes).await.expect("ws mask");
                bytes
            } else {
                [0u8; 4]
            };
            let mut payload = vec![0u8; len as usize];
            stream.read_exact(&mut payload).await.expect("ws payload");
            for (index, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[index % 4];
            }
            if opcode != 0x1 {
                continue;
            }
            return serde_json::from_slice(&payload).expect("ws json frame");
        }
    }

    async fn ws_call(stream: &mut TcpStream, id: u64, method: &str, params: Value) -> Value {
        ws_send(
            stream,
            &json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }),
        )
        .await;
        loop {
            let frame = timeout(RPC, ws_read(stream))
                .await
                .expect("rpc response timed out");
            if frame.get("id").and_then(Value::as_u64) == Some(id) {
                assert!(frame.get("error").is_none(), "rpc error: {frame}");
                return frame.get("result").cloned().unwrap_or(Value::Null);
            }
        }
    }

    async fn hello(address: &str, token: &str) -> Value {
        let mut stream = ws_connect(address, token).await;
        let result = ws_call(
            &mut stream,
            1,
            "session.hello",
            json!({
                "client_name": "local-embedded-wiring-test",
                "protocol_version": 1,
                "min_compatible_protocol": 1,
            }),
        )
        .await;
        stream.shutdown().await.ok();
        result
    }

    #[tokio::test]
    async fn local_embedded_refuses_non_loopback_bind() {
        let home = tempfile::tempdir().expect("temp HOME");
        let output = timeout(
            STARTUP,
            Command::new(binary())
                .env("HOME", home.path())
                .args(["serve", "--local-embedded", "--bind", "0.0.0.0:0", "--pair"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output(),
        )
        .await
        .expect("non-loopback local-embedded start must fail promptly")
        .expect("spawn braid serve --local-embedded");
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !output.status.success(),
            "a non-loopback local-embedded bind must exit non-zero (status {}): {combined}",
            output.status
        );
        assert!(
            !combined.contains("braid listening on http://"),
            "no listener may be announced: {combined}"
        );
        assert!(
            combined.to_ascii_lowercase().contains("loopback"),
            "the refusal must name the loopback requirement (status {}): {combined}",
            output.status
        );
    }

    #[tokio::test]
    async fn local_embedded_loopback_wires_registry_fs_and_diagnostics() {
        let home = tempfile::tempdir().expect("temp HOME");
        let project = tempfile::tempdir().expect("temp project root");
        write_allowed_root(home.path(), project.path());
        let (child, address, code) = spawn_serve(
            home.path(),
            &["--local-embedded", "--bind", "127.0.0.1:0", "--pair"],
        )
        .await;
        assert!(!code.is_empty(), "--pair must mint a bootstrap code");
        let client = reqwest::Client::new();
        let token = redeem_token(&client, &address, &code).await;

        let empty = get(&client, &format!("http://{address}/api/hosts")).await;
        let empty = if empty.status() == StatusCode::UNAUTHORIZED {
            timeout(
                RPC,
                client
                    .get(format!("http://{address}/api/hosts"))
                    .bearer_auth(&token)
                    .send(),
            )
            .await
            .expect("authenticated hosts GET timed out")
            .expect("authenticated hosts GET")
        } else {
            empty
        };
        assert_eq!(empty.status(), StatusCode::OK);
        let empty: Value = empty.json().await.expect("empty hosts body");
        assert!(
            empty
                .get("hosts")
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty),
            "a fresh host must have an empty registry: {empty}"
        );

        let created = timeout(
            RPC,
            client
                .post(format!("http://{address}/api/hosts"))
                .bearer_auth(&token)
                .json(&json!({
                    "display_name": "peer",
                    "base_url": "http://127.0.0.1:9101",
                    "token": "a".repeat(64),
                }))
                .send(),
        )
        .await
        .expect("host create timed out")
        .expect("host create");
        assert_eq!(created.status(), StatusCode::OK);
        let created: Value = created.json().await.expect("created host body");
        let host_id = created
            .get("host_id")
            .and_then(Value::as_str)
            .expect("created host id")
            .to_owned();

        let listed = timeout(
            RPC,
            client
                .get(format!("http://{address}/api/hosts"))
                .bearer_auth(&token)
                .send(),
        )
        .await
        .expect("hosts GET timed out")
        .expect("hosts GET");
        let listed: Value = listed.json().await.expect("hosts body");
        assert!(
            listed["hosts"]
                .as_array()
                .is_some_and(|hosts| hosts.iter().any(|host| host["host_id"] == json!(host_id))),
            "the created host must be listed: {listed}"
        );

        let deleted = timeout(
            RPC,
            client
                .delete(format!("http://{address}/api/hosts/{host_id}"))
                .bearer_auth(&token)
                .send(),
        )
        .await
        .expect("host delete timed out")
        .expect("host delete");
        assert_eq!(deleted.status(), StatusCode::OK);
        let after = timeout(
            RPC,
            client
                .get(format!("http://{address}/api/hosts"))
                .bearer_auth(&token)
                .send(),
        )
        .await
        .expect("hosts GET timed out")
        .expect("hosts GET");
        let after: Value = after.json().await.expect("hosts body");
        assert!(
            after["hosts"].as_array().is_some_and(Vec::is_empty),
            "deletion must leave an empty registry: {after}"
        );

        let fs = timeout(
            RPC,
            client
                .get(format!("http://{address}/api/fs/list"))
                .bearer_auth(&token)
                .send(),
        )
        .await
        .expect("fs list timed out")
        .expect("fs list");
        assert_eq!(fs.status(), StatusCode::OK);
        let fs: Value = fs.json().await.expect("fs list body");
        let canonical_root = project
            .path()
            .canonicalize()
            .expect("canonical project root");
        assert_eq!(
            fs["roots"],
            json!([canonical_root.to_string_lossy()]),
            "the configured root must be listed: {fs}"
        );

        let diagnostics = timeout(
            RPC,
            client
                .get(format!("http://{address}/api/diagnostics"))
                .bearer_auth(&token)
                .send(),
        )
        .await
        .expect("diagnostics timed out")
        .expect("diagnostics");
        assert_eq!(diagnostics.status(), StatusCode::OK);
        let disposition = diagnostics
            .headers()
            .get(CONTENT_DISPOSITION)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        assert!(
            disposition.contains("attachment"),
            "diagnostics must download as an attachment: {disposition}"
        );

        let hello = hello(&address, &token).await;
        assert_eq!(
            hello["host"]["kind"],
            json!("local_embedded"),
            "the CLI must boot a local embedded host: {hello}"
        );
        let capabilities = &hello["host"]["capabilities"];
        for key in [
            "supports_diagnostics",
            "supports_pr_sync",
            "supports_issue_sync",
            "supports_handoff",
            "supports_remote_fs",
        ] {
            assert_eq!(
                capabilities[key],
                json!(true),
                "{key} must be wired: {capabilities}"
            );
        }
        assert_eq!(
            capabilities["supports_sdk_bridge"],
            json!(false),
            "the optional SDK bridge stays gated: {capabilities}"
        );

        stop(child).await;
    }

    #[tokio::test]
    async fn default_serve_stays_remote_headless() {
        let home = tempfile::tempdir().expect("temp HOME");
        let (child, address, code) =
            spawn_serve(home.path(), &["--bind", "127.0.0.1:0", "--pair"]).await;
        let client = reqwest::Client::new();
        let token = redeem_token(&client, &address, &code).await;
        let hello = hello(&address, &token).await;
        assert_eq!(
            hello["host"]["kind"],
            json!("remote_headless"),
            "an ordinary serve must stay headless: {hello}"
        );
        let hosts = timeout(
            RPC,
            client
                .get(format!("http://{address}/api/hosts"))
                .bearer_auth(&token)
                .send(),
        )
        .await
        .expect("hosts GET timed out")
        .expect("hosts GET");
        assert_eq!(
            hosts.status(),
            StatusCode::FORBIDDEN,
            "a remote headless host must refuse the registry"
        );
        stop(child).await;
    }

    #[tokio::test]
    async fn local_embedded_pair_bootstrap_is_one_time() {
        let home = tempfile::tempdir().expect("temp HOME");
        let project = tempfile::tempdir().expect("temp project root");
        write_allowed_root(home.path(), project.path());
        let (child, address, code) = spawn_serve(
            home.path(),
            &["--local-embedded", "--bind", "127.0.0.1:0", "--pair"],
        )
        .await;
        let client = reqwest::Client::new();
        let _token = redeem_token(&client, &address, &code).await;
        let again = redeem(&client, &address, &code).await;
        assert_ne!(
            again.status(),
            StatusCode::OK,
            "the bootstrap code must be single-use"
        );
        stop(child).await;
    }
}
