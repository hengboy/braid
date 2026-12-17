use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use braid_browser::audit::{
    BrowserAudit, HostFactsBuilder, digest_action_input, redact_headers, redact_network_entry,
    redact_url,
};
use braid_browser::error::BrowserError;
use braid_browser::policy::{PolicyEngine, PolicyPermission};
use braid_browser::sandbox::{BrowserSandbox, BrowserSandboxConfig, assert_safe_relative};
use braid_browser::snapshot::{
    OopifFrameCapture, SnapshotCapture, SnapshotCdpSource, SnapshotConfig, SnapshotEngine,
    SnapshotRequest, subtree_hash,
};
use braid_core::storage::{Storage, StorageConfig};
use braid_protocol::browser::{
    BrowserAction, BrowserActionKind, BrowserActionResult, BrowserApprovalActionKind,
    BrowserNetworkEntry, BrowserPolicy, BrowserSession, BrowserSnapshotFormat, PolicyDecision,
    UrlPolicyRule,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn base_policy() -> BrowserPolicy {
    BrowserPolicy::default()
}

fn allow_policy() -> BrowserPolicy {
    BrowserPolicy {
        default_read: PolicyDecision::Allow,
        default_execute: PolicyDecision::Allow,
        default_download: PolicyDecision::Allow,
        default_upload: PolicyDecision::Allow,
        ..Default::default()
    }
}

fn origin_of(raw: &str) -> String {
    let parsed = url::Url::parse(raw).unwrap();
    match parsed.port() {
        Some(port) => format!(
            "{}://{}:{}",
            parsed.scheme(),
            parsed.host_str().unwrap(),
            port
        ),
        None => format!("{}://{}", parsed.scheme(), parsed.host_str().unwrap()),
    }
}

// ---------------------------------------------------------------------------
// Policy: protocol, metadata, private network, localhost and precedence
// ---------------------------------------------------------------------------

#[test]
fn hard_blocks_non_http_protocols_and_treats_data_blob_downloads_as_ask() {
    let engine = PolicyEngine::new();
    let policy = allow_policy();
    for url in [
        "file:///etc/passwd",
        "chrome://settings/",
        "devtools://devtools/bundled/inspector.html",
        "chrome-extension://abcdefghijklmnop/page.html",
        "javascript:alert(document.cookie)",
        "ftp://example.test/archive.zip",
    ] {
        for permission in [
            braid_protocol::browser::BrowserActionPermission::ReadUrl,
            braid_protocol::browser::BrowserActionPermission::ExecuteUrl,
            braid_protocol::browser::BrowserActionPermission::DownloadUrl,
            braid_protocol::browser::BrowserActionPermission::UploadFile,
        ] {
            let result = engine.evaluate_url(&policy, url, permission);
            assert_eq!(
                result.decision,
                PolicyDecision::Deny,
                "{url} must be denied"
            );
        }
    }

    let data_download = engine.evaluate_download(
        &policy,
        "data:text/plain;base64,aGVsbG8=",
        "note.txt",
        "text/plain",
    );
    assert_eq!(data_download.decision, PolicyDecision::Ask);
    assert!(data_download.requires_approval);
    assert_eq!(
        data_download.approval_kind,
        Some(BrowserApprovalActionKind::DownloadFile)
    );

    let blob_download = engine.evaluate_download(
        &policy,
        "blob:https://example.test/3f0c1e20-0000-4000-8000-000000000000",
        "export.csv",
        "text/csv",
    );
    assert_eq!(blob_download.decision, PolicyDecision::Ask);
    assert!(blob_download.requires_approval);
}

#[test]
fn hard_blocks_cloud_metadata_and_link_local_even_when_policy_allows_origin() {
    let engine = PolicyEngine::new();
    let urls = [
        "http://169.254.169.254/latest/meta-data/",
        "http://169.254.170.2/v2/credentials",
        "http://metadata.google.internal/computeMetadata/v1/",
        "http://100.100.100.200/latest/meta-data/",
        "http://192.0.0.192/opc/v2/instance/",
        "http://[fe80::1]/",
        "http://[::ffff:169.254.169.254]/latest/meta-data/",
        "http://[::ffff:100.100.100.200]/latest/meta-data/",
        "http://[::ffff:192.0.0.192]/",
    ];
    for url in urls {
        let mut policy = allow_policy();
        policy.allowed_origins.push(origin_of(url));
        policy.blocked_origins.clear();
        let result = engine.evaluate_url(
            &policy,
            url,
            braid_protocol::browser::BrowserActionPermission::ReadUrl,
        );
        assert_eq!(
            result.decision,
            PolicyDecision::Deny,
            "{url} must remain hard-blocked despite allowed_origins"
        );
    }
}

#[test]
fn blocks_rfc1918_and_private_ipv6_by_default_and_allows_explicit_origin() {
    let engine = PolicyEngine::new();
    let urls = [
        "http://10.0.0.5/admin",
        "http://172.16.8.4/internal",
        "http://192.168.1.20/status",
        "http://[fc00::1]/",
        "http://[fd12:3456::1]/",
    ];
    for url in urls {
        let result = engine.evaluate_url(
            &allow_policy(),
            url,
            braid_protocol::browser::BrowserActionPermission::ReadUrl,
        );
        assert_eq!(
            result.decision,
            PolicyDecision::Deny,
            "{url} must be denied"
        );
    }

    let mut policy = allow_policy();
    policy.allowed_origins = vec!["http://10.0.0.5:8080".to_owned()];
    assert_eq!(
        engine
            .evaluate_url(
                &policy,
                "http://10.0.0.5:8080/ok",
                braid_protocol::browser::BrowserActionPermission::ReadUrl,
            )
            .decision,
        PolicyDecision::Allow
    );
    assert_eq!(
        engine
            .evaluate_url(
                &policy,
                "http://10.0.0.5:9090/denied",
                braid_protocol::browser::BrowserActionPermission::ReadUrl,
            )
            .decision,
        PolicyDecision::Deny
    );
}

#[test]
fn localhost_is_isolated_by_exact_host_and_port() {
    let engine = PolicyEngine::new();
    let mut policy = allow_policy();
    policy.allowed_localhost_ports = vec![3000];

    let read = braid_protocol::browser::BrowserActionPermission::ReadUrl;
    assert_eq!(
        engine
            .evaluate_url(&policy, "http://localhost:3000/app", read)
            .decision,
        PolicyDecision::Allow
    );
    assert_eq!(
        engine
            .evaluate_url(&policy, "http://localhost:8080/app", read)
            .decision,
        PolicyDecision::Deny
    );
    assert_eq!(
        engine
            .evaluate_url(&policy, "http://127.0.0.1:3000/app", read)
            .decision,
        PolicyDecision::Allow
    );
    assert_eq!(
        engine
            .evaluate_url(&policy, "http://127.0.0.1:8080/app", read)
            .decision,
        PolicyDecision::Deny
    );
    assert_eq!(
        engine
            .evaluate_url(&policy, "http://[::1]:3000/app", read)
            .decision,
        PolicyDecision::Allow
    );
    assert_eq!(
        engine
            .evaluate_url(&policy, "http://[::1]:8080/app", read)
            .decision,
        PolicyDecision::Deny
    );
    assert_eq!(
        engine
            .evaluate_url(&policy, "http://[::ffff:127.0.0.1]:3000/", read)
            .decision,
        PolicyDecision::Allow
    );
    assert_eq!(
        engine
            .evaluate_url(&policy, "http://[::ffff:127.0.0.1]:8080/", read)
            .decision,
        PolicyDecision::Deny
    );
    assert_eq!(
        engine
            .evaluate_url(&policy, "http://localhost/app", read)
            .decision,
        PolicyDecision::Deny
    );

    let mut origin_policy = allow_policy();
    origin_policy.allowed_origins = vec!["http://localhost:3000".to_owned()];
    assert_eq!(
        engine
            .evaluate_url(&origin_policy, "http://localhost:3000/", read)
            .decision,
        PolicyDecision::Allow
    );
    assert_eq!(
        engine
            .evaluate_url(&origin_policy, "http://localhost:8080/", read)
            .decision,
        PolicyDecision::Deny
    );

    let mut wildcard_port_policy = allow_policy();
    wildcard_port_policy.allowed_origins = vec!["http://localhost".to_owned()];
    assert_eq!(
        engine
            .evaluate_url(&wildcard_port_policy, "http://localhost:80/", read)
            .decision,
        PolicyDecision::Allow
    );
    assert_eq!(
        engine
            .evaluate_url(&wildcard_port_policy, "http://localhost:8080/", read)
            .decision,
        PolicyDecision::Deny
    );
}

#[test]
fn rules_follow_deny_over_ask_over_allow_precedence() {
    let engine = PolicyEngine::new();
    let read = braid_protocol::browser::BrowserActionPermission::ReadUrl;
    let execute = braid_protocol::browser::BrowserActionPermission::ExecuteUrl;

    let mut policy = base_policy();
    policy.default_execute = PolicyDecision::Ask;
    policy.rules = vec![
        UrlPolicyRule {
            rule_id: "allow-site".to_owned(),
            url_pattern: "https://example.test/*".to_owned(),
            action: execute,
            decision: PolicyDecision::Allow,
            reason: None,
        },
        UrlPolicyRule {
            rule_id: "ask-site".to_owned(),
            url_pattern: "https://example.test/admin/*".to_owned(),
            action: execute,
            decision: PolicyDecision::Ask,
            reason: Some("admin confirmation".to_owned()),
        },
        UrlPolicyRule {
            rule_id: "deny-site".to_owned(),
            url_pattern: "https://example.test/admin/delete*".to_owned(),
            action: execute,
            decision: PolicyDecision::Deny,
            reason: Some("delete is denied".to_owned()),
        },
    ];
    let denied = engine.evaluate_url(&policy, "https://example.test/admin/delete?id=1", execute);
    assert_eq!(denied.decision, PolicyDecision::Deny);
    assert_eq!(denied.rule_id.as_deref(), Some("deny-site"));

    let ask = engine.evaluate_url(&policy, "https://example.test/admin/view", execute);
    assert_eq!(ask.decision, PolicyDecision::Ask);
    assert_eq!(ask.rule_id.as_deref(), Some("ask-site"));
    assert!(ask.requires_approval);

    let allowed = engine.evaluate_url(&policy, "https://example.test/home", execute);
    assert_eq!(allowed.decision, PolicyDecision::Allow);
    assert_eq!(allowed.rule_id.as_deref(), Some("allow-site"));

    policy.rules.retain(|rule| rule.rule_id != "deny-site");
    assert_eq!(
        engine
            .evaluate_url(&policy, "https://example.test/admin/delete?id=1", execute)
            .decision,
        PolicyDecision::Ask
    );

    let mut blocked = allow_policy();
    blocked.allowed_origins = vec!["https://example.test".to_owned()];
    blocked.blocked_origins = vec!["https://example.test".to_owned()];
    assert_eq!(
        engine
            .evaluate_url(&blocked, "https://example.test/", read)
            .decision,
        PolicyDecision::Deny
    );
}

#[test]
fn redirect_hop_intercepts_metadata_private_localhost_and_bad_protocol() {
    let engine = PolicyEngine::new();
    let mut policy = allow_policy();
    policy.allowed_localhost_ports = vec![3000];
    let read = braid_protocol::browser::BrowserActionPermission::ReadUrl;
    let execute = braid_protocol::browser::BrowserActionPermission::ExecuteUrl;

    let from = "https://public.example.test/redirect";
    for target in [
        "http://169.254.169.254/latest/meta-data/",
        "http://10.0.0.5/internal",
        "http://localhost:8080/secret",
        "file:///etc/passwd",
        "https://accounts.google.com/o/oauth2/auth",
    ] {
        let result = engine.evaluate_redirect_hop(&policy, from, target, 302, execute);
        assert_eq!(
            result.decision,
            PolicyDecision::Deny,
            "redirect to {target} must be blocked"
        );
    }

    assert_eq!(
        engine
            .evaluate_redirect_hop(&policy, from, "https://other.example.test/path", 302, read)
            .decision,
        PolicyDecision::Allow
    );
    assert_eq!(
        engine
            .evaluate_redirect_hop(&policy, from, "http://localhost:3000/ok", 301, read)
            .decision,
        PolicyDecision::Allow
    );
    assert_eq!(
        engine
            .evaluate_redirect_hop(&policy, from, "https://other.example.test/path", 200, read)
            .decision,
        PolicyDecision::Deny
    );

    let chain = engine.evaluate_redirect_chain(
        &policy,
        &[
            "https://public.example.test/".to_owned(),
            "https://middle.example.test/hop".to_owned(),
            "http://192.168.1.1/admin".to_owned(),
        ],
        read,
    );
    assert_eq!(chain.decision, PolicyDecision::Deny);
}

#[test]
fn sensitive_identity_providers_and_payment_pages_require_human_handoff() {
    let engine = PolicyEngine::new();
    for url in [
        "https://accounts.google.com/v3/signin",
        "https://login.microsoftonline.com/common/oauth2/authorize",
        "https://appleid.apple.com/auth/authorize",
        "https://acme.okta.com/app/UserHome",
        "https://tenant.auth0.com/login",
        "https://checkout.stripe.com/c/pay/cs_test",
        "https://www.paypal.com/checkoutnow",
        "https://checkout.adyen.com/checkout",
        "https://pages.braintreegateway.com/",
        "https://pay.google.com/gp/w/home/paymentmethods",
        "https://www.alipay.com/pay",
        "https://pay.weixin.qq.com/index.php/cashier",
    ] {
        assert!(engine.is_sensitive_host(url), "{url} must be sensitive");
    }
    assert!(!engine.is_sensitive_host("https://example.test/"));

    let mut policy = allow_policy();
    policy.allowed_origins = vec!["https://accounts.google.com".to_owned()];
    policy.rules.push(UrlPolicyRule {
        rule_id: "force-allow".to_owned(),
        url_pattern: "https://accounts.google.com/*".to_owned(),
        action: braid_protocol::browser::BrowserActionPermission::ExecuteUrl,
        decision: PolicyDecision::Allow,
        reason: None,
    });
    let result = engine.evaluate_interaction(
        &policy,
        "https://accounts.google.com/signin",
        braid_protocol::browser::BrowserActionPermission::ExecuteUrl,
    );
    assert!(
        matches!(result, Err(BrowserError::HumanHandoffRequired(_))),
        "login interaction must require human handoff even when rules allow"
    );
    assert_eq!(
        engine
            .evaluate_url(
                &policy,
                "https://accounts.google.com/signin",
                braid_protocol::browser::BrowserActionPermission::ExecuteUrl,
            )
            .decision,
        PolicyDecision::Deny
    );
    assert_eq!(
        engine
            .evaluate_url(
                &policy,
                "https://accounts.google.com/signin",
                braid_protocol::browser::BrowserActionPermission::ReadUrl,
            )
            .decision,
        PolicyDecision::Allow
    );
    assert!(
        engine
            .evaluate_interaction(
                &policy,
                "https://accounts.google.com/signin",
                braid_protocol::browser::BrowserActionPermission::ReadUrl,
            )
            .is_ok()
    );
}

#[test]
fn evaluate_script_is_disabled_by_default_and_strong_ask_when_enabled() {
    let engine = PolicyEngine::new();
    let mut policy = allow_policy();
    policy.rules.push(UrlPolicyRule {
        rule_id: "allow-execute".to_owned(),
        url_pattern: "https://example.test/*".to_owned(),
        action: braid_protocol::browser::BrowserActionPermission::ExecuteUrl,
        decision: PolicyDecision::Allow,
        reason: None,
    });
    policy.allow_script_evaluation = false;
    let denied = engine.evaluate_script(&policy, "https://example.test/");
    assert_eq!(denied.decision, PolicyDecision::Deny);
    assert_eq!(
        engine
            .evaluate(
                &policy,
                "https://example.test/",
                PolicyPermission::EvaluateScript
            )
            .decision,
        PolicyDecision::Deny
    );

    policy.allow_script_evaluation = true;
    let ask = engine.evaluate_script(&policy, "https://example.test/");
    assert_eq!(ask.decision, PolicyDecision::Ask);
    assert!(ask.requires_approval);
    assert_eq!(
        ask.approval_kind,
        Some(BrowserApprovalActionKind::ScriptEvaluation)
    );

    // Protocol and metadata hard blocks still win even when script evaluation is enabled.
    assert_eq!(
        engine
            .evaluate_script(&policy, "http://169.254.169.254/latest")
            .decision,
        PolicyDecision::Deny
    );
    assert_eq!(
        engine
            .evaluate_script(&policy, "javascript:alert(1)")
            .decision,
        PolicyDecision::Deny
    );
}

#[test]
fn high_risk_downloads_are_hard_blocked_and_mime_rules_apply() {
    let engine = PolicyEngine::new();
    for filename in [
        "setup.exe",
        "app.dmg",
        "installer.pkg",
        "engine.msi",
        "run.bat",
        "script.cmd",
        "run.ps1",
        "deploy.sh",
        "lib.dll",
        "lib.so",
        "lib.dylib",
        "page.html",
        "page.htm",
        "vector.svg",
        "data.xml",
        "module.wasm",
        "Bundle.app",
        "open.command",
        "UPPER.EXE",
    ] {
        assert!(
            engine.is_executable_download(filename, "application/octet-stream"),
            "{filename} must be hard-blocked"
        );
    }
    assert!(engine.is_executable_download("download.bin", "text/html"));
    assert!(engine.is_executable_download("download.bin", "image/svg+xml"));
    assert!(engine.is_executable_download("download.bin", "application/wasm"));
    assert!(!engine.is_executable_download("report.pdf", "application/pdf"));

    let mut policy = allow_policy();
    let normal = engine.evaluate_download(
        &policy,
        "https://example.test/report.pdf",
        "report.pdf",
        "application/pdf",
    );
    assert_eq!(normal.decision, PolicyDecision::Allow);

    let executable = engine.evaluate_download(
        &policy,
        "https://example.test/setup.exe",
        "setup.exe",
        "application/octet-stream",
    );
    assert_eq!(executable.decision, PolicyDecision::Deny);

    let data_html = engine.evaluate_download(
        &policy,
        "data:text/html,<script>alert(1)</script>",
        "page.txt",
        "text/html",
    );
    assert_eq!(data_html.decision, PolicyDecision::Deny);

    policy.default_download = PolicyDecision::Ask;
    let pdf_ask = engine.evaluate_download(
        &policy,
        "https://example.test/report.pdf",
        "report.pdf",
        "application/pdf",
    );
    assert_eq!(pdf_ask.decision, PolicyDecision::Ask);
    assert_eq!(
        pdf_ask.approval_kind,
        Some(BrowserApprovalActionKind::DownloadFile)
    );
}

// ---------------------------------------------------------------------------
// Sandbox: upload quotas, path traversal, cross-domain clearing, downloads
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_sandbox_enforces_quotas_and_prevents_traversal() {
    let temp = tempfile::tempdir().unwrap();
    let source_dir = temp.path().join("sources");
    tokio::fs::create_dir_all(&source_dir).await.unwrap();
    let source_a = source_dir.join("a.txt");
    tokio::fs::write(&source_a, b"hello world").await.unwrap();

    let sandbox = BrowserSandbox::new(BrowserSandboxConfig {
        root: temp.path().join("sandbox"),
        max_upload_files: 2,
        max_upload_file_bytes: 16,
        max_upload_total_bytes: 24,
    });

    let staged = sandbox
        .stage_upload(
            "session-1",
            &braid_protocol::browser::BrowserUploadStageRequest {
                filename: "../../etc/passwd".to_owned(),
                mime: "text/plain".to_owned(),
                source_path: source_a.to_string_lossy().into_owned(),
            },
        )
        .await
        .unwrap();
    assert_eq!(staged.filename, "passwd");
    assert_eq!(staged.size_bytes, 11);
    let expected_hash = hex::encode(Sha256::digest(b"hello world"));
    assert_eq!(staged.sha256, expected_hash);
    let canonical_uploads = tokio::fs::canonicalize(sandbox.uploads_dir("session-1"))
        .await
        .unwrap();
    assert!(std::path::Path::new(&staged.sandbox_path).starts_with(&canonical_uploads));
    assert!(std::path::Path::new(&staged.sandbox_path).is_file());

    let staged2 = sandbox
        .stage_upload(
            "session-1",
            &braid_protocol::browser::BrowserUploadStageRequest {
                filename: "b.txt".to_owned(),
                mime: "text/plain".to_owned(),
                source_path: source_a.to_string_lossy().into_owned(),
            },
        )
        .await
        .unwrap();
    assert_eq!(staged2.filename, "b.txt");

    let third = sandbox
        .stage_upload(
            "session-1",
            &braid_protocol::browser::BrowserUploadStageRequest {
                filename: "c.txt".to_owned(),
                mime: "text/plain".to_owned(),
                source_path: source_a.to_string_lossy().into_owned(),
            },
        )
        .await;
    assert!(
        matches!(third, Err(BrowserError::ResourceLimitExceeded(_))),
        "file count limit must reject the third upload"
    );

    let listed = sandbox.list_staged_uploads("session-1").unwrap();
    assert_eq!(listed.len(), 2);

    // Single-file and total-size limits.
    let big_source = source_dir.join("big.txt");
    tokio::fs::write(&big_source, vec![b'x'; 17]).await.unwrap();
    let single_limit = BrowserSandbox::new(BrowserSandboxConfig {
        root: temp.path().join("sandbox-single"),
        max_upload_files: 20,
        max_upload_file_bytes: 16,
        max_upload_total_bytes: 100,
    });
    let too_big = single_limit
        .stage_upload(
            "session-2",
            &braid_protocol::browser::BrowserUploadStageRequest {
                filename: "big.txt".to_owned(),
                mime: "text/plain".to_owned(),
                source_path: big_source.to_string_lossy().into_owned(),
            },
        )
        .await;
    assert!(matches!(
        too_big,
        Err(BrowserError::ResourceLimitExceeded(_))
    ));

    let source_short = source_dir.join("short.txt");
    tokio::fs::write(&source_short, b"1234567890")
        .await
        .unwrap();
    let source_extra = source_dir.join("extra.txt");
    tokio::fs::write(&source_extra, b"123456789012345")
        .await
        .unwrap();
    let total_limit = BrowserSandbox::new(BrowserSandboxConfig {
        root: temp.path().join("sandbox-total"),
        max_upload_files: 20,
        max_upload_file_bytes: 100,
        max_upload_total_bytes: 20,
    });
    total_limit
        .stage_upload(
            "session-3",
            &braid_protocol::browser::BrowserUploadStageRequest {
                filename: "short.txt".to_owned(),
                mime: "text/plain".to_owned(),
                source_path: source_short.to_string_lossy().into_owned(),
            },
        )
        .await
        .unwrap();
    let too_much_total = total_limit
        .stage_upload(
            "session-3",
            &braid_protocol::browser::BrowserUploadStageRequest {
                filename: "extra.txt".to_owned(),
                mime: "text/plain".to_owned(),
                source_path: source_extra.to_string_lossy().into_owned(),
            },
        )
        .await;
    assert!(matches!(
        too_much_total,
        Err(BrowserError::ResourceLimitExceeded(_))
    ));

    let missing = sandbox
        .stage_upload(
            "session-1",
            &braid_protocol::browser::BrowserUploadStageRequest {
                filename: "missing.txt".to_owned(),
                mime: "text/plain".to_owned(),
                source_path: source_dir.join("nope.txt").to_string_lossy().into_owned(),
            },
        )
        .await;
    assert!(matches!(missing, Err(BrowserError::InvalidRequest(_))));

    assert!(assert_safe_relative(std::path::Path::new("../escape")).is_err());
    assert!(assert_safe_relative(std::path::Path::new("/etc/passwd")).is_err());
    assert!(assert_safe_relative(std::path::Path::new("safe/file.txt")).is_ok());
}

#[tokio::test]
async fn cross_domain_navigation_physically_clears_uploads_and_rejects_cleared_ids() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("secret.txt");
    tokio::fs::write(&source, b"workspace secret")
        .await
        .unwrap();
    let sandbox = BrowserSandbox::new(BrowserSandboxConfig {
        root: temp.path().join("sandbox"),
        ..Default::default()
    });
    let request = braid_protocol::browser::BrowserUploadStageRequest {
        filename: "secret.txt".to_owned(),
        mime: "text/plain".to_owned(),
        source_path: source.to_string_lossy().into_owned(),
    };
    let first = sandbox.stage_upload("session-nav", &request).await.unwrap();
    let second = sandbox.stage_upload("session-nav", &request).await.unwrap();
    let ids = vec![first.staged_file_id.clone(), second.staged_file_id.clone()];
    assert_eq!(
        sandbox
            .resolve_staged_uploads("session-nav", &ids)
            .unwrap()
            .len(),
        2
    );

    // Same registrable domain (including subdomain, scheme and port changes) keeps uploads.
    assert!(
        !sandbox
            .on_navigation(
                "session-nav",
                "https://app.example.com/a",
                "https://api.example.com/b"
            )
            .await
            .unwrap()
    );
    assert!(sandbox.resolve_staged_uploads("session-nav", &ids).is_ok());
    assert!(
        !sandbox
            .on_navigation(
                "session-nav",
                "https://app.example.com/a",
                "http://app.example.com:8443/b"
            )
            .await
            .unwrap()
    );
    assert!(sandbox.resolve_staged_uploads("session-nav", &ids).is_ok());

    // Crossing eTLD+1 must physically remove uploads/ immediately.
    assert!(
        sandbox
            .on_navigation(
                "session-nav",
                "https://app.example.com/a",
                "https://evil.example.org/upload"
            )
            .await
            .unwrap()
    );
    assert!(!sandbox.uploads_dir("session-nav").exists());
    assert!(
        sandbox
            .list_staged_uploads("session-nav")
            .unwrap()
            .is_empty()
    );
    let resolved = sandbox.resolve_staged_uploads("session-nav", &[first.staged_file_id]);
    assert!(matches!(
        resolved,
        Err(BrowserError::UploadClearedOnCrossDomain)
    ));

    // Public-suffix aware: foo.co.uk -> bar.co.uk crosses domains; subdomain does not.
    let co_uk = sandbox.stage_upload("session-uk", &request).await.unwrap();
    assert!(
        !sandbox
            .on_navigation(
                "session-uk",
                "https://app.foo.co.uk/",
                "https://api.foo.co.uk/"
            )
            .await
            .unwrap()
    );
    assert!(
        sandbox
            .on_navigation(
                "session-uk",
                "https://app.foo.co.uk/",
                "https://app.bar.co.uk/"
            )
            .await
            .unwrap()
    );
    assert!(matches!(
        sandbox.resolve_staged_uploads("session-uk", &[co_uk.staged_file_id]),
        Err(BrowserError::UploadClearedOnCrossDomain)
    ));

    // The existing helper follows the same eTLD+1 clearing semantics.
    let helper_file = sandbox
        .stage_upload("session-helper", &request)
        .await
        .unwrap();
    assert!(
        sandbox
            .clear_uploads_on_cross_domain(
                "session-helper",
                "https://one.example.com/",
                "https://two.example.net/",
            )
            .await
            .unwrap()
    );
    assert!(matches!(
        sandbox.resolve_staged_uploads("session-helper", &[helper_file.staged_file_id]),
        Err(BrowserError::UploadClearedOnCrossDomain)
    ));
}

#[tokio::test]
async fn download_quarantine_blocks_active_files_and_sanitizes_names() {
    let temp = tempfile::tempdir().unwrap();
    let sandbox = BrowserSandbox::new(BrowserSandboxConfig {
        root: temp.path().join("sandbox"),
        ..Default::default()
    });
    let policy = BrowserPolicy {
        default_download: PolicyDecision::Allow,
        ..Default::default()
    };

    let allowed = sandbox
        .preflight_download(
            &policy,
            "session-dl",
            "dl-1",
            "https://example.test/report.pdf",
            "report.pdf",
            "application/pdf",
        )
        .unwrap();
    assert_eq!(allowed.decision, PolicyDecision::Allow);
    assert!(!allowed.requires_approval);
    assert_eq!(allowed.filename, "report.pdf");
    assert!(
        allowed
            .path
            .starts_with(sandbox.downloads_dir("session-dl"))
    );

    for bad_name in [
        "payload.exe",
        "dropper.dmg",
        "page.html",
        "graphic.svg",
        "mod.wasm",
    ] {
        let blocked = sandbox.preflight_download(
            &policy,
            "session-dl",
            "dl-bad",
            &format!("https://example.test/{bad_name}"),
            bad_name,
            "application/octet-stream",
        );
        assert!(
            matches!(blocked, Err(BrowserError::PolicyDenied(_))),
            "{bad_name} must be hard-blocked"
        );
    }

    let data_ask = sandbox
        .preflight_download(
            &policy,
            "session-dl",
            "dl-data",
            "data:application/octet-stream;base64,AAAA",
            "../../note.bin",
            "application/octet-stream",
        )
        .unwrap();
    assert_eq!(data_ask.decision, PolicyDecision::Ask);
    assert!(data_ask.requires_approval);
    assert_eq!(data_ask.filename, "note.bin");
    assert!(
        data_ask
            .path
            .starts_with(sandbox.downloads_dir("session-dl"))
    );

    let blob_ask = sandbox
        .preflight_download(
            &policy,
            "session-dl",
            "dl-blob",
            "blob:https://example.test/abc",
            "..\\..\\export.csv",
            "text/csv",
        )
        .unwrap();
    assert_eq!(blob_ask.decision, PolicyDecision::Ask);
    assert_eq!(blob_ask.filename, "export.csv");

    let path = sandbox
        .download_path("session-dl", "../../escape", "../../evil.pdf")
        .unwrap();
    assert!(path.starts_with(sandbox.downloads_dir("session-dl")));
    assert_eq!(path.file_name().unwrap().to_str(), Some("evil.pdf"));
    assert!(
        !path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    );
}

// ---------------------------------------------------------------------------
// Audit: redaction, SHA-256 action digests, host facts
// ---------------------------------------------------------------------------

#[test]
fn network_headers_and_url_secrets_are_redacted() {
    let mut headers = BTreeMap::new();
    headers.insert("Cookie".to_owned(), "session=topsecret".to_owned());
    headers.insert("Set-Cookie".to_owned(), "session=nextsecret".to_owned());
    headers.insert("Authorization".to_owned(), "Bearer secret-token".to_owned());
    headers.insert(
        "Proxy-Authorization".to_owned(),
        "Basic proxysecret".to_owned(),
    );
    headers.insert("X-Api-Key".to_owned(), "api-secret-value".to_owned());
    headers.insert("X-Auth-Token".to_owned(), "auth-secret-value".to_owned());
    headers.insert("Content-Type".to_owned(), "application/json".to_owned());
    headers.insert(
        "Referer".to_owned(),
        "https://example.test/callback?access_token=referer-secret&page=1".to_owned(),
    );

    let redacted = redact_headers(&headers);
    for (name, value) in &redacted {
        for secret in [
            "topsecret",
            "nextsecret",
            "secret-token",
            "proxysecret",
            "api-secret-value",
            "auth-secret-value",
            "referer-secret",
        ] {
            assert!(!value.contains(secret), "header {name} leaked {secret}");
        }
    }
    assert_eq!(
        redacted.get("Content-Type").map(String::as_str),
        Some("application/json")
    );

    let url = "https://example.test/callback?code=abc123&access_token=def456&id_token=ghi789&token=jkl000&api_key=mno111&page=2#access_token=frag222";
    let cleaned = redact_url(url);
    for secret in ["abc123", "def456", "ghi789", "jkl000", "mno111", "frag222"] {
        assert!(!cleaned.contains(secret), "URL leaked {secret}: {cleaned}");
    }
    assert!(cleaned.contains("page=2"));

    let mut entry = BrowserNetworkEntry {
        request_id: "req-1".to_owned(),
        session_id: "session-a".to_owned(),
        url: url.to_owned(),
        method: "GET".to_owned(),
        resource_type: "Fetch".to_owned(),
        redacted_headers: headers,
        ..Default::default()
    };
    redact_network_entry(&mut entry);
    assert!(!entry.url.contains("abc123"));
    assert!(!entry.redacted_headers["Authorization"].contains("secret-token"));
}

#[test]
fn action_input_digest_is_sha256_and_host_facts_capture_authoritative_events() {
    assert_eq!(
        digest_action_input("hello"),
        "sha256:2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
    );
    let raw = "user typed my-password-123 into the form";
    let digest = digest_action_input(raw);
    assert_ne!(digest, raw);
    assert!(!digest.contains("my-password-123"));

    let mut builder = HostFactsBuilder::new();
    builder.record_origin("https://app.example.test");
    builder.record_navigation_hop("https://app.example.test/callback?code=oauthsecret&ok=1");
    builder.record_blocked_redirect("http://169.254.169.254/latest", "cloud metadata");
    builder.record_user_denied("upload_file");
    builder.set_screenshot_blob_sha256(&"a".repeat(64));
    builder.set_download_path("/tmp/sandbox/report.pdf");
    builder.set_uploads_cleared(true);
    let facts = builder.build();
    assert!(
        facts
            .navigation_hops
            .iter()
            .any(|hop| hop == "https://app.example.test")
    );
    assert_eq!(facts.origin.as_deref(), Some("https://app.example.test"));
    assert_eq!(facts.blocked_redirect_count, 1);
    assert!(facts.uploads_cleared);
    assert_eq!(facts.screenshot_blob_sha256, Some("a".repeat(64)));
    assert!(
        facts
            .facts
            .iter()
            .any(|fact| fact.contains("visited_origin:https://app.example.test"))
    );
    assert!(facts.facts.iter().any(|fact| fact.contains("blocked:")));
    assert!(
        facts
            .facts
            .iter()
            .any(|fact| fact.contains("user_denied:upload_file"))
    );
    assert!(
        facts
            .facts
            .iter()
            .any(|fact| fact.contains(&format!("screenshot_blob_sha256:{}", "a".repeat(64))))
    );
}

#[tokio::test]
async fn audit_persists_only_digested_inputs_and_redacted_network_entries() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().to_path_buf(),
        ..Default::default()
    })
    .await
    .unwrap();

    let now = 1_700_000_000_000i64;
    let space: braid_protocol::browser::BrowserSpace = serde_json::from_value(json!({
        "space_id": "space-audit",
        "name": "Audit",
        "profile_dir_name": "profile-audit",
        "display_mode": "headless",
        "status": "idle",
        "created_at": now,
        "updated_at": now
    }))
    .unwrap();
    storage.upsert_browser_space(&space).await.unwrap();
    let session: BrowserSession = serde_json::from_value(json!({
        "session_id": "session-audit",
        "space_id": "space-audit",
        "url": "https://example.test/",
        "title": "Example",
        "status": "active",
        "created_at": now,
        "updated_at": now
    }))
    .unwrap();
    storage.upsert_browser_session(&session).await.unwrap();

    let audit = BrowserAudit::new(storage.clone());
    let action = BrowserAction {
        action_id: "action-1".to_owned(),
        session_id: "session-audit".to_owned(),
        actor: "agent:test".to_owned(),
        tool: "browser_act".to_owned(),
        origin: "https://example.test".to_owned(),
        action_kind: BrowserActionKind::Type,
        input_digest: "plaintext password hunter2".to_owned(),
        result_status: BrowserActionResult::WaitingApproval,
        trace_id: "trace-1".to_owned(),
        started_at: now,
        ..Default::default()
    };
    audit.record_action(&action).await.unwrap();

    let listed = audit.list_actions("session-audit", 10).await.unwrap();
    assert_eq!(listed.len(), 1);
    let saved_digest = &listed[0].input_digest;
    assert!(saved_digest.starts_with("sha256:"));
    assert_eq!(saved_digest.len(), "sha256:".len() + 64);
    assert!(!saved_digest.contains("hunter2"));
    assert_eq!(
        *saved_digest,
        digest_action_input("plaintext password hunter2")
    );

    let mut facts_builder = HostFactsBuilder::new();
    facts_builder.record_navigation_hop("https://example.test/next?access_token=leakme&ok=1");
    facts_builder.record_blocked_redirect("http://10.0.0.1/", "private network");
    facts_builder.record_user_denied("download_file");
    facts_builder.set_screenshot_blob_sha256(&"b".repeat(64));
    let facts = facts_builder.build();
    let finished = audit
        .finish_action("action-1", BrowserActionResult::Ok, &facts, Some(now + 50))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.result_status, BrowserActionResult::Ok);
    assert_eq!(finished.finished_at, Some(now + 50));
    assert!(
        finished
            .host_facts
            .navigation_hops
            .iter()
            .all(|hop| !hop.contains("leakme"))
    );
    assert!(
        finished
            .host_facts
            .facts
            .iter()
            .any(|fact| fact.contains("blocked:"))
    );
    assert!(
        finished
            .host_facts
            .facts
            .iter()
            .any(|fact| fact.contains("user_denied:download_file"))
    );
    assert_eq!(finished.host_facts.blocked_redirect_count, 1);

    let mut network = BrowserNetworkEntry {
        request_id: "req-1".to_owned(),
        session_id: "session-audit".to_owned(),
        url: "https://example.test/api?api_key=supersecret".to_owned(),
        method: "GET".to_owned(),
        resource_type: "XHR".to_owned(),
        started_at: now,
        ..Default::default()
    };
    let mut headers = BTreeMap::new();
    headers.insert("Cookie".to_owned(), "sid=secret-cookie".to_owned());
    network.redacted_headers = headers;
    audit.record_network_entry(network);
    let entries = audit.list_network("session-audit");
    assert_eq!(entries.len(), 1);
    assert!(!entries[0].url.contains("supersecret"));
    assert!(!entries[0].redacted_headers["Cookie"].contains("secret-cookie"));
}

// ---------------------------------------------------------------------------
// Snapshot: merge, refs, budgets, diff, masking, OOPIF, performance
// ---------------------------------------------------------------------------

fn button_ax_tree(count: i64, name_prefix: &str) -> Value {
    let nodes: Vec<Value> = (1..=count)
        .map(|id| {
            json!({
                "role": { "value": "button" },
                "name": { "value": format!("{name_prefix} {id}") },
                "backendDOMNodeId": id,
                "properties": [
                    { "name": "focusable", "value": { "type": "boolean", "value": true } }
                ]
            })
        })
        .collect();
    json!({ "nodes": nodes })
}

fn button_dom_snapshot(count: i64, url: &str, title: &str) -> Value {
    let nodes: Vec<Value> = (1..=count)
        .map(|id| {
            json!({
                "nodeName": "button",
                "nodeValue": "",
                "backendNodeId": id,
                "attributes": { "type": "button" }
            })
        })
        .collect();
    let indices: Vec<i64> = (0..count).collect();
    let bounds: Vec<Vec<f64>> = (0..count)
        .map(|idx| vec![10.0 + (idx as f64) * 5.0, 20.0, 100.0 + idx as f64, 24.0])
        .collect();
    json!({
        "documents": [{
            "documentURL": url,
            "title": title,
            "nodes": nodes,
            "layout": { "nodeIndex": indices, "bounds": bounds }
        }],
        "strings": []
    })
}

fn capture_with_buttons(count: i64, url: &str, title: &str, name_prefix: &str) -> SnapshotCapture {
    SnapshotCapture::new(
        url,
        title,
        button_ax_tree(count, name_prefix),
        button_dom_snapshot(count, url, title),
    )
}

fn session_fixture(session_id: &str, url: &str, title: &str) -> BrowserSession {
    BrowserSession {
        session_id: session_id.to_owned(),
        url: url.to_owned(),
        title: title.to_owned(),
        ..Default::default()
    }
}

#[test]
fn snapshot_budget_caps_interactive_nodes_at_200_and_truncates_text_at_8k() {
    let mut engine = SnapshotEngine::new(SnapshotConfig::default());
    let capture = capture_with_buttons(250, "https://example.test/", "Many buttons", "Button");
    let snapshot = engine
        .build_snapshot(
            "session-budget",
            capture,
            &SnapshotRequest {
                include_diff: false,
                include_screenshot: false,
                max_nodes: None,
            },
        )
        .unwrap();
    assert_eq!(snapshot.nodes.len(), 200);
    assert_eq!(snapshot.node_count, 200);
    assert!(snapshot.nodes.iter().all(|node| node.interactive));
    assert_eq!(snapshot.nodes[0].node_ref, "e1");
    assert_eq!(snapshot.nodes[199].node_ref, "e200");
    assert_eq!(snapshot.format, BrowserSnapshotFormat::Combined);
    assert!(!snapshot.text_truncated);

    // Build long text names to exceed the 8 KiB text excerpt budget.
    let long_nodes: Vec<Value> = (1..=30)
        .map(|id| {
            json!({
                "role": { "value": "button" },
                "name": { "value": format!("{}-{id}", "x".repeat(500)) },
                "backendDOMNodeId": id
            })
        })
        .collect();
    let long_capture = SnapshotCapture::new(
        "https://example.test/long",
        "Long text",
        json!({ "nodes": long_nodes }),
        button_dom_snapshot(30, "https://example.test/long", "Long text"),
    );
    let long_snapshot = engine
        .build_snapshot(
            "session-budget",
            long_capture,
            &SnapshotRequest {
                include_diff: false,
                include_screenshot: false,
                max_nodes: Some(10),
            },
        )
        .unwrap();
    assert_eq!(long_snapshot.nodes.len(), 10);
    assert!(long_snapshot.text_truncated);
    assert!(long_snapshot.text_excerpt.len() <= 8 * 1024);
    assert!(std::str::from_utf8(long_snapshot.text_excerpt.as_bytes()).is_ok());
}

#[test]
fn snapshot_refs_resolve_from_lru_cache_and_become_stale_on_navigation_or_eviction() {
    let mut engine = SnapshotEngine::new(SnapshotConfig {
        cache_capacity: 1,
        ..Default::default()
    });
    let first = engine
        .build_snapshot(
            "session-refs",
            capture_with_buttons(3, "https://example.test/one", "One", "Go"),
            &SnapshotRequest::default(),
        )
        .unwrap();
    let handle = engine
        .resolve_ref("session-refs", &first.snapshot_id, "e2")
        .unwrap();
    assert_eq!(handle.backend_node_id, Some(2));
    assert_eq!(handle.frame_id, "main");
    assert_eq!(handle.role, "button");
    assert!(engine.validate_ref(&first, "e3").is_ok());
    assert!(matches!(
        engine.validate_ref(&first, "e99"),
        Err(BrowserError::StaleSnapshot)
    ));

    engine.on_navigation("session-refs");
    assert!(matches!(
        engine.resolve_ref("session-refs", &first.snapshot_id, "e2"),
        Err(BrowserError::StaleSnapshot)
    ));

    let first = engine
        .build_snapshot(
            "session-refs",
            capture_with_buttons(3, "https://example.test/one", "One", "Go"),
            &SnapshotRequest::default(),
        )
        .unwrap();
    assert!(
        engine
            .resolve_ref("session-refs", &first.snapshot_id, "e1")
            .is_ok()
    );
    let second = engine
        .build_snapshot(
            "session-refs",
            capture_with_buttons(3, "https://example.test/two", "Two", "Go"),
            &SnapshotRequest::default(),
        )
        .unwrap();
    assert!(
        engine
            .resolve_ref("session-refs", &second.snapshot_id, "e1")
            .is_ok()
    );
    assert!(matches!(
        engine.resolve_ref("session-refs", &first.snapshot_id, "e1"),
        Err(BrowserError::StaleSnapshot)
    ));
    assert!(matches!(
        engine.resolve_ref("other-session", &second.snapshot_id, "e1"),
        Err(BrowserError::StaleSnapshot)
    ));
}

#[test]
fn snapshot_incremental_diff_uses_subtree_hashes_for_added_removed_and_changed() {
    let mut engine = SnapshotEngine::new(SnapshotConfig::default());
    let session = "session-diff";
    let first = engine
        .build_snapshot(
            session,
            capture_with_buttons(2, "https://example.test/", "Diff", "Item"),
            &SnapshotRequest {
                include_diff: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(first.diff.is_none());

    // Second page: backend 1 removed, backend 2 renamed (changed), backend 3 added.
    let second_ax = json!({
        "nodes": [
            { "role": { "value": "button" }, "name": { "value": "Item 2 renamed" }, "backendDOMNodeId": 2 },
            { "role": { "value": "button" }, "name": { "value": "Item 3" }, "backendDOMNodeId": 3 }
        ]
    });
    let second_dom = json!({
        "documents": [{
            "documentURL": "https://example.test/",
            "title": "Diff",
            "nodes": [
                { "nodeName": "button", "backendNodeId": 2, "attributes": {} },
                { "nodeName": "button", "backendNodeId": 3, "attributes": {} }
            ],
            "layout": { "nodeIndex": [0, 1], "bounds": [[0.0, 0.0, 10.0, 10.0], [0.0, 20.0, 10.0, 10.0]] }
        }]
    });
    let second = engine
        .build_snapshot(
            session,
            SnapshotCapture::new(
                "https://example.test/",
                "Diff",
                second_ax.clone(),
                second_dom.clone(),
            ),
            &SnapshotRequest {
                include_diff: true,
                ..Default::default()
            },
        )
        .unwrap();
    let diff = second.diff.as_ref().expect("diff must be computed");
    assert_eq!(diff.base_snapshot_id, first.snapshot_id);
    assert_eq!(diff.added.len(), 1);
    assert_eq!(diff.added[0].backend_node_id, Some(3));
    assert_eq!(diff.changed.len(), 1);
    assert_eq!(diff.changed[0].backend_node_id, Some(2));
    assert_eq!(diff.changed[0].name, "Item 2 renamed");
    assert_eq!(diff.removed_refs, vec!["e1".to_owned()]);
    assert_eq!(diff.unchanged_count, 0);
    assert_ne!(
        subtree_hash(&first.nodes[1]),
        subtree_hash(&second.nodes[0])
    );

    // Rebuilding identical content yields all-unchanged diff.
    let third = engine
        .build_snapshot(
            session,
            SnapshotCapture::new("https://example.test/", "Diff", second_ax, second_dom),
            &SnapshotRequest {
                include_diff: true,
                ..Default::default()
            },
        )
        .unwrap();
    let third_diff = third.diff.as_ref().unwrap();
    assert!(third_diff.added.is_empty());
    assert!(third_diff.changed.is_empty());
    assert!(third_diff.removed_refs.is_empty());
    assert_eq!(third_diff.unchanged_count, 2);
}

#[test]
fn sensitive_login_and_payment_pages_mask_snapshot_text_and_values() {
    let mut engine = SnapshotEngine::new(SnapshotConfig::default());
    let ax = json!({
        "nodes": [
            {
                "role": { "value": "textbox" },
                "name": { "value": "Password" },
                "value": { "value": "hunter2-super-secret" },
                "backendDOMNodeId": 11
            },
            {
                "role": { "value": "StaticText" },
                "name": { "value": "Welcome alice@secret.test" },
                "backendDOMNodeId": 12
            }
        ]
    });
    let dom = json!({
        "documents": [{
            "documentURL": "https://accounts.google.com/v3/signin?token=leak",
            "title": "Sign in - Google Accounts",
            "nodes": [
                { "nodeName": "input", "backendNodeId": 11, "attributes": { "type": "password" } },
                { "nodeName": "span", "backendNodeId": 12, "attributes": {} }
            ],
            "layout": { "nodeIndex": [0, 1], "bounds": [[0.0, 0.0, 200.0, 30.0], [0.0, 40.0, 200.0, 20.0]] }
        }]
    });
    let snapshot = engine
        .build_snapshot(
            "session-sensitive",
            SnapshotCapture::new(
                "https://accounts.google.com/v3/signin?token=leak",
                "Sign in - Google Accounts",
                ax,
                dom,
            ),
            &SnapshotRequest::default(),
        )
        .unwrap();
    let serialized = serde_json::to_string(&snapshot).unwrap();
    for secret in ["hunter2-super-secret", "alice@secret.test", "token=leak"] {
        assert!(
            !serialized.contains(secret),
            "sensitive snapshot leaked {secret}: {serialized}"
        );
    }
    assert!(snapshot.text_excerpt.contains("REDACTED"));
    assert!(snapshot.nodes.iter().all(|node| node.name == "[REDACTED]"));
    assert!(snapshot.nodes.iter().all(|node| {
        node.value
            .as_deref()
            .map(|v| v == "[REDACTED]")
            .unwrap_or(true)
    }));

    // Payment checkout is masked too.
    let payment = engine
        .build_snapshot(
            "session-sensitive",
            capture_with_buttons(
                2,
                "https://checkout.stripe.com/pay/cs_test",
                "Checkout",
                "Pay",
            ),
            &SnapshotRequest::default(),
        )
        .unwrap();
    assert!(payment.text_excerpt.contains("REDACTED"));
    assert!(payment.nodes.iter().all(|node| node.name == "[REDACTED]"));
}

#[test]
fn oopif_frames_are_flattened_and_unauthorized_cross_site_frames_are_hidden() {
    let mut engine = SnapshotEngine::new(SnapshotConfig::default());
    let ax_frame = |label: &str, backend: i64| {
        json!({
            "nodes": [
                { "role": { "value": "button" }, "name": { "value": label }, "backendDOMNodeId": backend }
            ]
        })
    };
    let capture = capture_with_buttons(1, "https://app.example.com/", "Main", "MainButton")
        .with_allowed_oopif_origins(vec!["https://widget.partner.test".to_owned()])
        .with_oopif_frame(OopifFrameCapture {
            frame_id: "frame-ads".to_owned(),
            origin: "https://ads.thirdparty.test".to_owned(),
            url: Some("https://ads.thirdparty.test/slot".to_owned()),
            ax_tree: ax_frame("Injected advert", 101),
            dom_snapshot: None,
        })
        .with_oopif_frame(OopifFrameCapture {
            frame_id: "frame-same-site".to_owned(),
            origin: "https://api.example.com".to_owned(),
            url: Some("https://api.example.com/widget".to_owned()),
            ax_tree: ax_frame("Same-site button", 102),
            dom_snapshot: None,
        })
        .with_oopif_frame(OopifFrameCapture {
            frame_id: "frame-widget".to_owned(),
            origin: "https://widget.partner.test".to_owned(),
            url: Some("https://widget.partner.test/embed".to_owned()),
            ax_tree: ax_frame("Approved partner button", 103),
            dom_snapshot: None,
        });
    let snapshot = engine
        .build_snapshot("session-oopif", capture, &SnapshotRequest::default())
        .unwrap();
    let serialized = serde_json::to_string(&snapshot).unwrap();
    assert!(!serialized.contains("Injected advert"));
    let frames: HashSet<&str> = snapshot
        .nodes
        .iter()
        .map(|node| node.frame_id.as_str())
        .collect();
    assert!(frames.contains("main"));
    assert!(frames.contains("frame-same-site"));
    assert!(frames.contains("frame-widget"));
    assert!(!frames.contains("frame-ads"));
    let partner = snapshot
        .nodes
        .iter()
        .find(|node| node.name == "Approved partner button")
        .unwrap();
    assert_eq!(partner.frame_id, "frame-widget");
    assert_eq!(partner.backend_node_id, Some(103));
}

struct MockCdpSource {
    calls: Arc<Mutex<Vec<&'static str>>>,
    ax: Value,
    dom: Value,
    oopif: Vec<OopifFrameCapture>,
}

#[async_trait]
impl SnapshotCdpSource for MockCdpSource {
    async fn get_full_ax_tree(
        &self,
        _session_id: &str,
    ) -> braid_browser::error::BrowserResult<Value> {
        tokio::time::sleep(Duration::from_millis(80)).await;
        self.calls.lock().unwrap().push("ax");
        Ok(self.ax.clone())
    }

    async fn capture_dom_snapshot(
        &self,
        _session_id: &str,
    ) -> braid_browser::error::BrowserResult<Value> {
        tokio::time::sleep(Duration::from_millis(80)).await;
        self.calls.lock().unwrap().push("dom");
        Ok(self.dom.clone())
    }

    async fn collect_oopif_frames(
        &self,
        _session_id: &str,
    ) -> braid_browser::error::BrowserResult<Vec<OopifFrameCapture>> {
        tokio::time::sleep(Duration::from_millis(80)).await;
        self.calls.lock().unwrap().push("oopif");
        Ok(self.oopif.clone())
    }
}

#[tokio::test]
async fn concurrent_cdp_capture_merges_ax_dom_and_oopif_within_latency_budget() {
    let mut engine = SnapshotEngine::new(SnapshotConfig::default());
    let session = session_fixture("session-cdp", "https://app.example.com/", "Main");
    let calls = Arc::new(Mutex::new(Vec::new()));
    let source = MockCdpSource {
        calls: calls.clone(),
        ax: button_ax_tree(2, "Button"),
        dom: button_dom_snapshot(2, "https://app.example.com/", "Main"),
        oopif: vec![OopifFrameCapture {
            frame_id: "frame-1".to_owned(),
            origin: "https://app.example.com".to_owned(),
            url: Some("https://app.example.com/frame".to_owned()),
            ax_tree: json!({
                "nodes": [
                    { "role": { "value": "button" }, "name": { "value": "Frame button" }, "backendDOMNodeId": 50 }
                ]
            }),
            dom_snapshot: None,
        }],
    };
    let mut policy = base_policy();
    policy.allowed_origins.clear();

    let started = Instant::now();
    let snapshot = engine
        .capture_from_source(
            &source,
            &session,
            Some(&policy),
            &SnapshotRequest {
                include_diff: false,
                include_screenshot: false,
                max_nodes: None,
            },
        )
        .await
        .unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(220),
        "parallel capture took {elapsed:?}; sequential would be ~240ms"
    );
    let mut called = calls.lock().unwrap().clone();
    called.sort_unstable();
    assert_eq!(called, vec!["ax", "dom", "oopif"]);
    assert_eq!(snapshot.node_count, 3);
    assert!(snapshot.nodes.iter().any(|node| node.frame_id == "frame-1"));
}

#[test]
fn snapshot_build_and_diff_of_200_nodes_stays_under_5ms_pure_compute() {
    let mut engine = SnapshotEngine::new(SnapshotConfig::default());
    let session = "session-perf";
    let capture_first = capture_with_buttons(200, "https://example.test/", "Perf", "Button");
    let first = engine
        .build_snapshot(
            session,
            capture_first,
            &SnapshotRequest {
                include_diff: false,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(first.nodes.len(), 200);

    let mut best = Duration::from_secs(1);
    for _ in 0..5 {
        // Build a fresh engine so the measured work is only build + incremental diff.
        let mut measured = SnapshotEngine::new(SnapshotConfig::default());
        let previous = measured
            .build_snapshot(
                session,
                capture_with_buttons(200, "https://example.test/", "Perf", "Button"),
                &SnapshotRequest::default(),
            )
            .unwrap();
        let next_capture = capture_with_buttons(200, "https://example.test/", "Perf", "Renamed");
        let started = Instant::now();
        let next = measured
            .build_snapshot(
                session,
                next_capture,
                &SnapshotRequest {
                    include_diff: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let elapsed = started.elapsed();
        assert_eq!(next.nodes.len(), 200);
        let diff = next.diff.as_ref().unwrap();
        assert_eq!(diff.base_snapshot_id, previous.snapshot_id);
        assert_eq!(diff.changed.len(), 200);
        if elapsed < best {
            best = elapsed;
        }
    }
    assert!(
        best < Duration::from_millis(5),
        "200-node build+diff pure compute took {best:?}, expected < 5ms"
    );
}
