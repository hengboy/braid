//! Page-level prompt normalization helpers shared by the Chromium engine and the control plane.
//!
//! JavaScript dialogs, HTTP authentication challenges and site permission requests all reduce to
//! one [`BrowserPagePrompt`] wire model so the service can keep a single ordered per-session queue
//! and a per-origin permission memory table.

use braid_protocol::browser::{BrowserPagePrompt, BrowserPromptKind};
use serde_json::Value;

/// Map a CDP `Page.javascriptDialogOpening` dialog type onto the wire prompt kind.
pub fn prompt_kind_from_dialog_type(dialog_type: &str) -> BrowserPromptKind {
    match dialog_type.trim().to_ascii_lowercase().as_str() {
        "alert" => BrowserPromptKind::Alert,
        "confirm" | "beforeunload" => BrowserPromptKind::Confirm,
        "prompt" => BrowserPromptKind::Prompt,
        _ => BrowserPromptKind::Unknown,
    }
}

/// Build a normalized prompt from one CDP `Page.javascriptDialogOpening` event payload.
///
/// Returns `None` when the payload has no recognizable dialog type or message, so malformed events
/// can never enter the pending queue.
pub fn prompt_from_dialog_event(
    prompt_id: impl Into<String>,
    session_id: &str,
    fallback_origin: Option<&str>,
    params: &Value,
    created_at: i64,
) -> Option<BrowserPagePrompt> {
    let dialog_type = params
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let kind = prompt_kind_from_dialog_type(dialog_type);
    if kind == BrowserPromptKind::Unknown {
        return None;
    }
    let message = params
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let default_value = params
        .get("defaultPrompt")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let origin = params
        .get("url")
        .and_then(Value::as_str)
        .map(origin_from_url)
        .filter(|origin| !origin.is_empty())
        .or_else(|| {
            fallback_origin
                .map(origin_from_url)
                .filter(|origin| !origin.is_empty())
        });
    Some(BrowserPagePrompt {
        prompt_id: prompt_id.into(),
        session_id: session_id.to_owned(),
        kind,
        message,
        default_value,
        origin,
        permission: None,
        created_at,
    })
}

/// Build a prompt for an HTTP authentication challenge.
pub fn http_auth_prompt(
    prompt_id: impl Into<String>,
    session_id: &str,
    origin: impl Into<String>,
    message: impl Into<String>,
    created_at: i64,
) -> BrowserPagePrompt {
    let origin = origin.into();
    let origin = Some(origin).filter(|value| !value.is_empty());
    BrowserPagePrompt {
        prompt_id: prompt_id.into(),
        session_id: session_id.to_owned(),
        kind: BrowserPromptKind::HttpAuth,
        message: message.into(),
        default_value: None,
        origin,
        permission: None,
        created_at,
    }
}

/// Build a prompt for a site permission request.
pub fn site_permission_prompt(
    prompt_id: impl Into<String>,
    session_id: &str,
    origin: impl Into<String>,
    permission: impl Into<String>,
    message: impl Into<String>,
    created_at: i64,
) -> BrowserPagePrompt {
    let origin = origin.into();
    BrowserPagePrompt {
        prompt_id: prompt_id.into(),
        session_id: session_id.to_owned(),
        kind: BrowserPromptKind::Permission,
        message: message.into(),
        default_value: None,
        origin: (!origin.is_empty()).then_some(origin),
        permission: Some(permission.into()),
        created_at,
    }
}

fn origin_from_url(raw: &str) -> String {
    url::Url::parse(raw)
        .ok()
        .and_then(|url| {
            let host = url.host_str()?;
            Some(match url.port() {
                Some(port) => format!("{}://{}:{}", url.scheme(), host, port),
                None => format!("{}://{}", url.scheme(), host),
            })
        })
        .unwrap_or_default()
}

/// Key used by the service site-permission memory table.
pub fn site_permission_key(
    origin: &str,
    permission: Option<&str>,
    kind: BrowserPromptKind,
) -> String {
    let normalized = origin.trim().trim_end_matches('/').to_ascii_lowercase();
    let permission = permission
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(kind.as_str());
    format!("{normalized}|{}", permission.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dialog_kind_mapping_and_prompt_construction() {
        assert_eq!(
            prompt_kind_from_dialog_type("alert"),
            BrowserPromptKind::Alert
        );
        assert_eq!(
            prompt_kind_from_dialog_type("confirm"),
            BrowserPromptKind::Confirm
        );
        assert_eq!(
            prompt_kind_from_dialog_type("prompt"),
            BrowserPromptKind::Prompt
        );
        assert_eq!(
            prompt_kind_from_dialog_type("beforeunload"),
            BrowserPromptKind::Confirm
        );
        assert_eq!(
            prompt_kind_from_dialog_type("something-new"),
            BrowserPromptKind::Unknown
        );

        let prompt = prompt_from_dialog_event(
            "p-1",
            "session-1",
            Some("https://fallback.example/"),
            &json!({
                "type": "prompt",
                "message": "Your name?",
                "defaultPrompt": "Ada",
                "url": "https://app.example/login?next=/",
            }),
            1234,
        )
        .expect("prompt built");
        assert_eq!(prompt.prompt_id, "p-1");
        assert_eq!(prompt.session_id, "session-1");
        assert_eq!(prompt.kind, BrowserPromptKind::Prompt);
        assert_eq!(prompt.message, "Your name?");
        assert_eq!(prompt.default_value.as_deref(), Some("Ada"));
        assert_eq!(prompt.origin.as_deref(), Some("https://app.example"));
        assert_eq!(prompt.created_at, 1234);

        let fallback = prompt_from_dialog_event(
            "p-2",
            "session-1",
            Some("https://fallback.example:8443/path"),
            &json!({ "type": "alert", "message": "Hi" }),
            10,
        )
        .unwrap();
        assert_eq!(
            fallback.origin.as_deref(),
            Some("https://fallback.example:8443")
        );

        assert!(
            prompt_from_dialog_event("p-3", "session-1", None, &json!({ "message": "x" }), 1)
                .is_none()
        );
    }

    #[test]
    fn http_auth_and_permission_prompts_and_keys() {
        let auth = http_auth_prompt("a-1", "s-1", "https://example.test", "401", 5);
        assert_eq!(auth.kind, BrowserPromptKind::HttpAuth);
        assert_eq!(auth.origin.as_deref(), Some("https://example.test"));

        let permission = site_permission_prompt(
            "p-1",
            "s-1",
            "https://example.test/",
            "camera",
            "Allow camera?",
            6,
        );
        assert_eq!(permission.kind, BrowserPromptKind::Permission);
        assert_eq!(permission.permission.as_deref(), Some("camera"));
        assert_eq!(
            site_permission_key(
                "https://example.test/",
                Some("Camera"),
                BrowserPromptKind::Permission
            ),
            "https://example.test|camera"
        );
    }
}
