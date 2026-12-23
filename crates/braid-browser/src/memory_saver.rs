//! Memory Saver: pure idle-discard policy and protection predicates for background browser tabs.
//!
//! The policy is intentionally synchronous and side-effect free so every protection rule is
//! table-testable; [`crate::service::BrowserService`] collects the live signals, applies the policy
//! and performs the discard/restore side effects.

use braid_protocol::browser::BrowserMemorySaverConfig;

/// Why a session was kept alive during a Memory Saver sweep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemorySaverSkipReason {
    /// Memory Saver is disabled in the host configuration.
    Disabled,
    /// The session has not been idle longer than the configured timeout.
    RecentlyActive,
    /// The session is already discarded.
    AlreadyDiscarded,
    /// An active agent holds the session's control lease.
    ActiveAgentLease,
    /// Page audio is playing and the tab is not muted.
    AudioPlaying,
    /// A page-level prompt is waiting for a decision.
    PendingPrompt,
    /// A browser approval is still pending for the session.
    PendingApproval,
    /// The page holds unsaved edits or form input.
    UnsavedEdits,
    /// DevTools is attached to the tab.
    DevtoolsAttached,
    /// The session is the only active tab of its space.
    OnlyActiveTab,
}

/// Decision for one candidate session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemorySaverDecision {
    Discard,
    Skip(MemorySaverSkipReason),
}

/// Pure signals describing one browser session's eligibility for Memory Saver discard.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MemorySaverCandidate {
    pub session_id: String,
    /// Last observed activity timestamp in milliseconds since the Unix epoch.
    pub last_active_at: i64,
    pub discarded: bool,
    pub active_agent_lease: bool,
    pub audio_playing: bool,
    pub pending_prompt: bool,
    pub pending_approval: bool,
    pub has_unsaved_edits: bool,
    pub devtools_attached: bool,
    /// Number of live, non-discarded tabs in the session's space.
    pub active_tabs_in_space: usize,
}

/// Pure policy deciding whether an idle session may be discarded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemorySaverPolicy {
    config: BrowserMemorySaverConfig,
}

impl Default for MemorySaverPolicy {
    fn default() -> Self {
        Self::new(BrowserMemorySaverConfig::default())
    }
}

impl MemorySaverPolicy {
    /// Build a policy from the shared wire configuration.
    pub fn new(config: BrowserMemorySaverConfig) -> Self {
        Self { config }
    }

    /// Current configuration.
    pub fn config(&self) -> &BrowserMemorySaverConfig {
        &self.config
    }

    /// Evaluate every protection rule in a stable order.
    pub fn evaluate(&self, candidate: &MemorySaverCandidate, now_ms: i64) -> MemorySaverDecision {
        if !self.config.enabled {
            return MemorySaverDecision::Skip(MemorySaverSkipReason::Disabled);
        }
        if candidate.discarded {
            return MemorySaverDecision::Skip(MemorySaverSkipReason::AlreadyDiscarded);
        }
        if candidate.active_agent_lease {
            return MemorySaverDecision::Skip(MemorySaverSkipReason::ActiveAgentLease);
        }
        if candidate.audio_playing {
            return MemorySaverDecision::Skip(MemorySaverSkipReason::AudioPlaying);
        }
        if candidate.pending_prompt {
            return MemorySaverDecision::Skip(MemorySaverSkipReason::PendingPrompt);
        }
        if candidate.pending_approval {
            return MemorySaverDecision::Skip(MemorySaverSkipReason::PendingApproval);
        }
        if candidate.has_unsaved_edits {
            return MemorySaverDecision::Skip(MemorySaverSkipReason::UnsavedEdits);
        }
        if candidate.devtools_attached {
            return MemorySaverDecision::Skip(MemorySaverSkipReason::DevtoolsAttached);
        }
        if candidate.active_tabs_in_space <= 1 {
            return MemorySaverDecision::Skip(MemorySaverSkipReason::OnlyActiveTab);
        }
        let timeout = self.config.idle_timeout_ms.max(1);
        let elapsed = now_ms.saturating_sub(candidate.last_active_at);
        if elapsed < timeout {
            return MemorySaverDecision::Skip(MemorySaverSkipReason::RecentlyActive);
        }
        MemorySaverDecision::Discard
    }

    /// Convenience boolean form of [`Self::evaluate`].
    pub fn should_discard(&self, candidate: &MemorySaverCandidate, now_ms: i64) -> bool {
        self.evaluate(candidate, now_ms) == MemorySaverDecision::Discard
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR_MS: i64 = 60 * 60 * 1000;
    const NOW_MS: i64 = 100 * HOUR_MS;

    fn candidate() -> MemorySaverCandidate {
        MemorySaverCandidate {
            session_id: "session-1".to_owned(),
            last_active_at: NOW_MS - 5 * HOUR_MS,
            discarded: false,
            active_agent_lease: false,
            audio_playing: false,
            pending_prompt: false,
            pending_approval: false,
            has_unsaved_edits: false,
            devtools_attached: false,
            active_tabs_in_space: 2,
        }
    }

    #[test]
    fn default_config_is_enabled_and_four_hours() {
        let config = BrowserMemorySaverConfig::default();
        assert!(config.enabled);
        assert_eq!(config.idle_timeout_ms, 4 * HOUR_MS);
        assert_eq!(MemorySaverPolicy::default().config(), &config);
    }

    #[test]
    fn table_driven_protection_rules() {
        struct Case {
            name: &'static str,
            mutate: fn(&mut MemorySaverCandidate),
            config: BrowserMemorySaverConfig,
            now: i64,
            expected: MemorySaverDecision,
        }
        let disabled = BrowserMemorySaverConfig {
            enabled: false,
            ..Default::default()
        };
        let one_ms = BrowserMemorySaverConfig {
            enabled: true,
            idle_timeout_ms: 1,
        };
        let cases = vec![
            Case {
                name: "idle session is discarded at the four hour boundary",
                mutate: |_| {},
                config: BrowserMemorySaverConfig::default(),
                now: NOW_MS + HOUR_MS,
                expected: MemorySaverDecision::Discard,
            },
            Case {
                name: "session younger than timeout is kept",
                mutate: |c| c.last_active_at = NOW_MS - 3 * HOUR_MS,
                config: BrowserMemorySaverConfig::default(),
                now: NOW_MS,
                expected: MemorySaverDecision::Skip(MemorySaverSkipReason::RecentlyActive),
            },
            Case {
                name: "disabled policy never discards",
                mutate: |_| {},
                config: disabled,
                now: NOW_MS,
                expected: MemorySaverDecision::Skip(MemorySaverSkipReason::Disabled),
            },
            Case {
                name: "already discarded session is skipped",
                mutate: |c| c.discarded = true,
                config: BrowserMemorySaverConfig::default(),
                now: NOW_MS,
                expected: MemorySaverDecision::Skip(MemorySaverSkipReason::AlreadyDiscarded),
            },
            Case {
                name: "active agent lease protects the session",
                mutate: |c| c.active_agent_lease = true,
                config: BrowserMemorySaverConfig::default(),
                now: NOW_MS,
                expected: MemorySaverDecision::Skip(MemorySaverSkipReason::ActiveAgentLease),
            },
            Case {
                name: "playing audible audio protects the session",
                mutate: |c| c.audio_playing = true,
                config: BrowserMemorySaverConfig::default(),
                now: NOW_MS,
                expected: MemorySaverDecision::Skip(MemorySaverSkipReason::AudioPlaying),
            },
            Case {
                name: "pending page prompt protects the session",
                mutate: |c| c.pending_prompt = true,
                config: BrowserMemorySaverConfig::default(),
                now: NOW_MS,
                expected: MemorySaverDecision::Skip(MemorySaverSkipReason::PendingPrompt),
            },
            Case {
                name: "pending approval protects the session",
                mutate: |c| c.pending_approval = true,
                config: BrowserMemorySaverConfig::default(),
                now: NOW_MS,
                expected: MemorySaverDecision::Skip(MemorySaverSkipReason::PendingApproval),
            },
            Case {
                name: "unsaved edits protect the session",
                mutate: |c| c.has_unsaved_edits = true,
                config: BrowserMemorySaverConfig::default(),
                now: NOW_MS,
                expected: MemorySaverDecision::Skip(MemorySaverSkipReason::UnsavedEdits),
            },
            Case {
                name: "attached devtools protect the session",
                mutate: |c| c.devtools_attached = true,
                config: BrowserMemorySaverConfig::default(),
                now: NOW_MS,
                expected: MemorySaverDecision::Skip(MemorySaverSkipReason::DevtoolsAttached),
            },
            Case {
                name: "the only active tab of a space is protected",
                mutate: |c| c.active_tabs_in_space = 1,
                config: BrowserMemorySaverConfig::default(),
                now: NOW_MS,
                expected: MemorySaverDecision::Skip(MemorySaverSkipReason::OnlyActiveTab),
            },
            Case {
                name: "zero active tabs is treated as protected",
                mutate: |c| c.active_tabs_in_space = 0,
                config: BrowserMemorySaverConfig::default(),
                now: NOW_MS,
                expected: MemorySaverDecision::Skip(MemorySaverSkipReason::OnlyActiveTab),
            },
            Case {
                name: "custom timeout boundary is inclusive",
                mutate: |c| c.last_active_at = NOW_MS - 1,
                config: one_ms,
                now: NOW_MS,
                expected: MemorySaverDecision::Discard,
            },
        ];

        for case in cases {
            let mut candidate = candidate();
            (case.mutate)(&mut candidate);
            let policy = MemorySaverPolicy::new(case.config);
            assert_eq!(
                policy.evaluate(&candidate, case.now),
                case.expected,
                "case `{}`",
                case.name
            );
            assert_eq!(
                policy.should_discard(&candidate, case.now),
                case.expected == MemorySaverDecision::Discard,
                "case `{}` bool form",
                case.name
            );
        }
    }

    #[test]
    fn protection_precedence_is_stable_when_multiple_signals_are_present() {
        let mut candidate = candidate();
        candidate.active_agent_lease = true;
        candidate.audio_playing = true;
        candidate.has_unsaved_edits = true;
        candidate.devtools_attached = true;
        let policy = MemorySaverPolicy::default();
        assert_eq!(
            policy.evaluate(&candidate, NOW_MS),
            MemorySaverDecision::Skip(MemorySaverSkipReason::ActiveAgentLease)
        );
    }
}
