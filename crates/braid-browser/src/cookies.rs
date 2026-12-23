//! Cookie import validation, device-bound cookie filtering and CDP payload helpers.

use braid_protocol::browser::BrowserCookieInput;
use serde_json::{Value, json};

/// Longest accepted cookie name in bytes.
pub const MAX_COOKIE_NAME_LEN: usize = 256;
/// Longest accepted cookie value in bytes.
pub const MAX_COOKIE_VALUE_LEN: usize = 4096;
/// Longest accepted cookie domain in bytes.
pub const MAX_COOKIE_DOMAIN_LEN: usize = 253;
/// Longest accepted cookie path in bytes.
pub const MAX_COOKIE_PATH_LEN: usize = 1024;

/// Validated cookies plus counts and warnings for skipped entries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CookieImportPlan {
    pub cookies: Vec<BrowserCookieInput>,
    pub skipped_count: u32,
    pub warnings: Vec<String>,
}

/// Validate and sanitize a batch of imported cookies.
///
/// Empty names, invalid domains, oversized values and malformed attributes are
/// rejected (counted as skipped with a warning). Device-bound security cookies
/// such as Google `__Secure-1PSIDTS` are always skipped so an imported session
/// can never poison the operator's device-bound credentials.
pub fn sanitize_cookies(input: &[BrowserCookieInput]) -> CookieImportPlan {
    let mut plan = CookieImportPlan::default();
    for (index, cookie) in input.iter().enumerate() {
        let label = if cookie.name.trim().is_empty() {
            format!("cookie[{index}]")
        } else {
            format!("cookie `{}`", cookie.name.trim())
        };
        if is_device_bound_cookie(&cookie.name) {
            plan.skipped_count = plan.skipped_count.saturating_add(1);
            plan.warnings
                .push(format!("{label} is device-bound and was skipped"));
            continue;
        }
        match sanitize_cookie(cookie) {
            Ok(cleaned) => plan.cookies.push(cleaned),
            Err(reason) => {
                plan.skipped_count = plan.skipped_count.saturating_add(1);
                plan.warnings.push(format!("{label} skipped: {reason}"));
            }
        }
    }
    plan
}

/// Validate and normalize one cookie entry.
pub fn sanitize_cookie(cookie: &BrowserCookieInput) -> Result<BrowserCookieInput, String> {
    let name = cookie.name.trim();
    validate_cookie_name(name)?;
    validate_cookie_value(&cookie.value)?;
    let domain = sanitize_cookie_domain(&cookie.domain)?;
    let path = match cookie.path.as_deref().map(str::trim) {
        None | Some("") => "/".to_owned(),
        Some(path) => {
            if !path.starts_with('/') {
                return Err("cookie path must start with `/`".to_owned());
            }
            if path.len() > MAX_COOKIE_PATH_LEN {
                return Err("cookie path is too long".to_owned());
            }
            if path.chars().any(|character| character.is_control()) {
                return Err("cookie path contains control characters".to_owned());
            }
            path.to_owned()
        }
    };
    let same_site = match cookie.same_site.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(raw) => Some(normalize_same_site(raw)?),
    };
    let expires = cookie.expires.filter(|seconds| *seconds > 0);
    Ok(BrowserCookieInput {
        name: name.to_owned(),
        value: cookie.value.clone(),
        domain,
        path: Some(path),
        secure: cookie.secure,
        http_only: cookie.http_only,
        same_site,
        expires,
    })
}

/// Validate and normalize a cookie domain for import or clearing.
pub fn sanitize_cookie_domain(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("cookie domain is empty".to_owned());
    }
    if trimmed.len() > MAX_COOKIE_DOMAIN_LEN {
        return Err("cookie domain is too long".to_owned());
    }
    if trimmed.chars().any(|character| {
        character.is_control()
            || character.is_whitespace()
            || matches!(character, '/' | '\\' | ':' | '@' | '?' | '#' | ';' | ',')
    }) {
        return Err("cookie domain contains invalid characters".to_owned());
    }
    let without_dot = trimmed.trim_start_matches('.');
    if without_dot.is_empty() || without_dot.contains("..") || without_dot.starts_with('.') {
        return Err("cookie domain is invalid".to_owned());
    }
    if without_dot.ends_with('.') {
        return Err("cookie domain is invalid".to_owned());
    }
    for label in without_dot.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '-')
        {
            return Err("cookie domain contains an invalid label".to_owned());
        }
    }
    let normalized = without_dot.to_ascii_lowercase();
    if trimmed.starts_with('.') {
        Ok(format!(".{normalized}"))
    } else {
        Ok(normalized)
    }
}

/// Normalize a clear filter domain to a lowercase host without a leading dot.
pub fn sanitize_clear_domain(raw: &str) -> Result<String, String> {
    let normalized = sanitize_cookie_domain(raw)?;
    Ok(normalized.trim_start_matches('.').to_owned())
}

/// Whether cookie `cookie_domain` matches an optional clear filter.
pub fn cookie_domain_matches(cookie_domain: &str, filter: &str) -> bool {
    let cookie = cookie_domain
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    let filter = filter.trim().trim_start_matches('.').to_ascii_lowercase();
    if cookie.is_empty() || filter.is_empty() {
        return false;
    }
    cookie == filter
        || cookie.ends_with(&format!(".{filter}"))
        || filter.ends_with(&format!(".{cookie}"))
}

/// Whether a cookie name belongs to a known device-bound security cookie family.
pub fn is_device_bound_cookie(name: &str) -> bool {
    let normalized = name.trim();
    if normalized.is_empty() {
        return false;
    }
    let upper = normalized.to_ascii_uppercase();
    if upper.contains("PSIDTS") || upper.contains("PSIDCC") {
        return true;
    }
    matches!(
        normalized,
        "__Host-1PLSID" | "__Host-3PLSID" | "__Host-GAPS" | "__Secure-OSID"
    )
}

/// Build one CDP `Network.setCookies` cookie parameter object.
pub fn cookie_to_cdp_params(cookie: &BrowserCookieInput) -> Value {
    let mut params = json!({
        "name": cookie.name,
        "value": cookie.value,
        "domain": cookie.domain,
        "path": cookie.path.as_deref().unwrap_or("/"),
        "secure": cookie.secure.unwrap_or(false),
        "httpOnly": cookie.http_only.unwrap_or(false),
    });
    if let Some(same_site) = cookie.same_site.as_deref() {
        params["sameSite"] = json!(same_site);
    }
    if let Some(expires) = cookie.expires.filter(|seconds| *seconds > 0) {
        params["expires"] = json!(expires as f64);
    }
    params
}

fn validate_cookie_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("cookie name is empty".to_owned());
    }
    if name.len() > MAX_COOKIE_NAME_LEN {
        return Err("cookie name is too long".to_owned());
    }
    if name.chars().any(|character| {
        character.is_control() || character.is_whitespace() || matches!(character, ';' | '=' | ',')
    }) {
        return Err("cookie name contains invalid characters".to_owned());
    }
    Ok(())
}

fn validate_cookie_value(value: &str) -> Result<(), String> {
    if value.len() > MAX_COOKIE_VALUE_LEN {
        return Err("cookie value is too long".to_owned());
    }
    if value.contains('\0') || value.contains('\r') || value.contains('\n') {
        return Err("cookie value contains control characters".to_owned());
    }
    Ok(())
}

fn normalize_same_site(raw: &str) -> Result<String, String> {
    match raw.to_ascii_lowercase().as_str() {
        "strict" => Ok("Strict".to_owned()),
        "lax" => Ok("Lax".to_owned()),
        "none" | "no_restriction" => Ok("None".to_owned()),
        _ => Err("cookie same_site must be Strict, Lax or None".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie(name: &str, value: &str, domain: &str) -> BrowserCookieInput {
        BrowserCookieInput {
            name: name.to_owned(),
            value: value.to_owned(),
            domain: domain.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn sanitize_cookie_normalizes_defaults_and_attributes() {
        let cleaned = sanitize_cookie(&BrowserCookieInput {
            name: " session ".to_owned(),
            value: "abc".to_owned(),
            domain: ".Example.COM".to_owned(),
            path: None,
            secure: Some(true),
            http_only: Some(true),
            same_site: Some("lax".to_owned()),
            expires: Some(1_900_000_000),
        })
        .expect("valid cookie");
        assert_eq!(cleaned.name, "session");
        assert_eq!(cleaned.domain, ".example.com");
        assert_eq!(cleaned.path.as_deref(), Some("/"));
        assert_eq!(cleaned.secure, Some(true));
        assert_eq!(cleaned.http_only, Some(true));
        assert_eq!(cleaned.same_site.as_deref(), Some("Lax"));
        let cdp = cookie_to_cdp_params(&cleaned);
        assert_eq!(cdp["name"], json!("session"));
        assert_eq!(cdp["httpOnly"], json!(true));
        assert_eq!(cdp["sameSite"], json!("Lax"));
        assert_eq!(cdp["expires"], json!(1_900_000_000.0));
    }

    #[test]
    fn sanitize_cookies_rejects_empty_name_bad_domain_and_long_value() {
        let plan = sanitize_cookies(&[
            cookie("", "value", "example.com"),
            cookie("ok", "value", "bad domain"),
            cookie("long", &"x".repeat(MAX_COOKIE_VALUE_LEN + 1), "example.com"),
            cookie("good", "value", "example.com"),
        ]);
        assert_eq!(plan.cookies.len(), 1);
        assert_eq!(plan.cookies[0].name, "good");
        assert_eq!(plan.skipped_count, 3);
        assert_eq!(plan.warnings.len(), 3);
    }

    #[test]
    fn sanitize_cookies_skips_device_bound_google_cookies() {
        let plan = sanitize_cookies(&[
            cookie("__Secure-1PSIDTS", "device-bound", ".google.com"),
            cookie("SID", "normal", ".google.com"),
        ]);
        assert_eq!(plan.cookies.len(), 1);
        assert_eq!(plan.cookies[0].name, "SID");
        assert_eq!(plan.skipped_count, 1);
        assert!(plan.warnings[0].contains("__Secure-1PSIDTS"));
        assert!(plan.warnings[0].contains("device-bound"));
    }

    #[test]
    fn cookie_domain_matching_covers_subdomains() {
        assert!(cookie_domain_matches(".example.com", "example.com"));
        assert!(cookie_domain_matches("example.com", ".example.com"));
        assert!(cookie_domain_matches("sub.example.com", "example.com"));
        assert!(!cookie_domain_matches("notexample.com", "example.com"));
        assert_eq!(
            sanitize_clear_domain(".Example.COM").expect("domain"),
            "example.com"
        );
        assert!(sanitize_cookie_domain("https://example.com").is_err());
    }
}
