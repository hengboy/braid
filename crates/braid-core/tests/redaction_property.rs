//! Property-style invariants for the shared redaction policy.
//!
//! The generator is deterministic so a failure always reproduces, and it deliberately mixes
//! labels, separators, quotes, URLs and multi-byte text instead of replaying hand-written cases.

use braid_core::redaction::redact;

/// Small deterministic PRNG (xorshift64*), so a counterexample is reproducible from its seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
}

const FRAGMENTS: &[&str] = &[
    "token",
    "password",
    "cookie",
    "authorization",
    "x-api-key",
    "pairing",
    "code",
    "secret",
    "server",
    "Bearer",
    "Basic",
    "auth.",
    "=",
    ":",
    "\"",
    "'",
    "{",
    "}",
    ",",
    "&",
    "?",
    "/",
    ".",
    "-",
    "_",
    "braid.v1",
    "550e8400-e29b-41d4-a716-446655440000",
    "https://user:pass@host/v1?token=x",
    "ws://127.0.0.1:8787/ws/rpc",
    "ordinary",
    "文本",
    "é",
    "\u{1F600}",
];

fn generated_line(rng: &mut Rng) -> String {
    let mut line = String::new();
    let fragments = 1 + rng.below(14);
    for _ in 0..fragments {
        line.push_str(FRAGMENTS[rng.below(FRAGMENTS.len())]);
        match rng.below(4) {
            0 => line.push(' '),
            1 => line.push('\t'),
            2 => line.push('\n'),
            _ => {}
        }
    }
    line
}

#[test]
fn redaction_is_idempotent_and_preserves_line_structure() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for case in 0..20_000 {
        let line = generated_line(&mut rng);
        let once = redact(&line);
        let twice = redact(&once);
        assert_eq!(
            once, twice,
            "redaction must be idempotent; case {case} input {line:?}"
        );
        assert_eq!(
            line.matches('\n').count(),
            once.matches('\n').count(),
            "line breaks must survive; case {case} input {line:?}"
        );
    }
}

#[test]
fn redaction_never_leaves_a_generated_credential_shape() {
    let mut rng = Rng(0xD1B5_4A32_D192_ED03);
    for case in 0..5_000 {
        // A guaranteed credential position: a labelled assignment whose value is token-shaped.
        let secret = format!(
            "{:016x}{:016x}{:016x}{:016x}",
            rng.next(),
            rng.next(),
            rng.next(),
            rng.next()
        );
        let label = [
            "token=",
            "password=",
            "Authorization: Bearer ",
            "pairing_code=",
            "api_key=",
            "auth.",
        ][rng.below(6)];
        let input = format!("prefix {label}{secret} suffix\n");
        let output = redact(&input);
        assert!(
            !output.contains(&secret),
            "credential leaked; case {case} input {input:?} output {output:?}"
        );
        assert!(
            output.contains("[redacted]"),
            "a masked value must stay visible; case {case} output {output:?}"
        );
    }
}

#[test]
fn re_redacting_a_masked_line_is_a_no_op() {
    // Regression: these forms used to gain a `]`, wrap the marker, or re-mask an `auth.` prefix
    // when the diagnostics bundle re-redacted an already redacted log tail.
    for line in [
        "password=hunter2",
        "token = \"hunter2\"",
        "auth.auth-subprotocol-55",
        "Cookie: braid_session=abc123",
        "Authorization: Bearer abcdef",
        "server password hunter2",
        "Basic auth.\tsecret",
    ] {
        let once = redact(line);
        assert_eq!(redact(&once), once, "line is not stable: {line:?}");
    }
}

#[test]
fn redaction_preserves_credential_free_text() {
    // Ordinary operational text must pass through byte-identical: over-masking hides the evidence
    // an operator opens the log tail for.
    let safe = [
        "turn",
        "started",
        "thread-0193b7c1",
        "/Users/dev/project/src/main.rs",
        "cargo test --locked",
        "2026-12-10T12:00:00.123456Z",
        "INFO",
        "duration=42ms",
        "count=123",
        "braid.v1",
        "550e8400-e29b-41d4-a716-446655440000",
        "文本",
        "é",
        "🎉",
        "http://127.0.0.1:8787/health",
        "refs/heads/main",
    ];
    let mut rng = Rng(0xABCD_EF01_2345_6789);
    for case in 0..5_000 {
        let mut line = String::new();
        for _ in 0..1 + rng.below(10) {
            line.push_str(safe[rng.below(safe.len())]);
            line.push(' ');
        }
        let output = redact(&line);
        assert_eq!(
            output, line,
            "credential-free line was rewritten; case {case}"
        );
    }
}

#[test]
fn redaction_keeps_every_character_boundary() {
    let mut rng = Rng(0x0123_4567_89AB_CDEF);
    for case in 0..5_000 {
        let line = generated_line(&mut rng);
        let output = redact(&line);
        // Re-redacting a shortened prefix must not panic on a split multi-byte character; the
        // function takes &str, so any panic here would be a boundary bug in the scanner itself.
        for end in (0..=line.len()).step_by(7) {
            if line.is_char_boundary(end) {
                let _ = redact(&line[..end]);
            }
        }
        assert!(
            output.chars().count() <= line.chars().count() + 64,
            "case {case}: redaction must not invent text"
        );
    }
}
