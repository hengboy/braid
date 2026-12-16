//! Seatbelt denial parsing.
//!
//! The kernel reports a refusal as a `com.apple.sandbox.reporting` violation line named after the
//! profile message, for example:
//!
//! ```text
//! Sandbox: cat(4821) deny(1) file-read-data /Users/tester/.ssh/id_ed25519
//! ```
//!
//! The host turns that into a structured [`SandboxViolation`] so the workbench can offer a path
//! grant instead of showing the raw log line.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxViolation {
    pub path: String,
    pub operation: String,
    pub detail: String,
}

pub fn parse_seatbelt_denial(line: &str) -> Option<SandboxViolation> {
    let trimmed = line.trim();
    let marker = trimmed.find("deny")?;
    let mut rest = trimmed[marker + "deny".len()..].trim_start();
    if let Some(after_open) = rest.strip_prefix('(') {
        rest = after_open.split_once(')')?.1.trim_start();
    }
    let mut parts = rest.splitn(2, char::is_whitespace);
    let operation = parts.next()?.trim().to_string();
    if operation.is_empty() || !operation.starts_with("file-") && !operation.starts_with("mach-") {
        return None;
    }
    let path = parts.next()?.trim().to_string();
    if path.is_empty() {
        return None;
    }
    Some(SandboxViolation {
        path,
        operation,
        detail: trimmed.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kernel_reporting_line() {
        let line = "2026-12-16 17:43:02.123 kernel[0:17b7] [com.apple.sandbox.reporting:violation] \
                    Sandbox: cat(4821) deny(1) file-read-data /Users/tester/.ssh/id_ed25519";
        let violation = parse_seatbelt_denial(line).expect("violation");
        assert_eq!(violation.operation, "file-read-data");
        assert_eq!(violation.path, "/Users/tester/.ssh/id_ed25519");
        assert!(violation.detail.contains("braid") || violation.detail.contains("Sandbox"));
    }

    #[test]
    fn parses_error_stream_shape_without_pid_suffix() {
        let violation =
            parse_seatbelt_denial("Sandbox: deny file-write* /tmp/probe").expect("violation");
        assert_eq!(violation.operation, "file-write*");
        assert_eq!(violation.path, "/tmp/probe");
    }

    #[test]
    fn ignores_unrelated_lines() {
        assert!(parse_seatbelt_denial("git status: On branch main").is_none());
        assert!(parse_seatbelt_denial("Sandbox: cat(1) deny(1) file-read-data").is_none());
    }
}
