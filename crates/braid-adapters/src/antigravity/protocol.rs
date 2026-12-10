//! Pure helpers for Antigravity (`agy`) CLI model discovery, effort splitting and launch flags.

use std::collections::HashMap;

use braid_protocol::domain::PermissionMode;
use braid_protocol::host::ModelDescriptor;

/// Canonical reasoning-effort ordering exposed in the workbench picker.
const EFFORT_ORDER: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// Fallback model reported when `agy models` is unavailable or returns no models.
pub(crate) fn fallback_model() -> ModelDescriptor {
    ModelDescriptor {
        model_id: "antigravity/default".to_owned(),
        display_name: "Antigravity Default".to_owned(),
        reasoning_efforts: Vec::new(),
        default_reasoning_effort: None,
    }
}

/// Extracts a semantic-looking version token from `agy --version` output.
pub(crate) fn parse_version(text: &str) -> Option<String> {
    let first_line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    for token in first_line.split_whitespace() {
        let trimmed = token.trim_start_matches('v');
        if trimmed.chars().next().is_some_and(|ch| ch.is_ascii_digit()) && trimmed.contains('.') {
            return Some(trimmed.to_owned());
        }
    }
    Some(first_line.to_owned())
}

/// Reports whether `agy` probe output indicates missing or expired authentication.
pub(crate) fn mentions_antigravity_auth_failure(text: &str) -> bool {
    let lowered = text.to_lowercase();
    lowered.contains("authentication required")
        || lowered.contains("auth required")
        || lowered.contains("not logged in")
        || lowered.contains("login required")
        || crate::executable::mentions_auth_failure(text)
}

/// Parses `agy models` tab-separated stdout into grouped `(base model, reasoning efforts)` entries.
///
/// `agy models` emits effort-suffixed lines such as `gemini-4-neon-high\tGemini 4 Neon (High)`,
/// whereas `agy acp`'s `session/set_config_option` selects the base model family (`gemini-4-neon`)
/// and `thought_level` (`high`) separately. Grouping effort-suffixed entries aligns both spaces
/// while leaving non-effort variants such as `gemini-pro-orchestrator-neon` intact.
pub(crate) fn parse_models_output(stdout: &str) -> Vec<ModelDescriptor> {
    struct FamilyAccumulator {
        model_id: String,
        display_name: String,
        efforts: Vec<String>,
        default_effort: Option<String>,
    }

    let mut families: Vec<FamilyAccumulator> = Vec::new();
    let mut index_by_id: HashMap<String, usize> = HashMap::new();

    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((raw_id, raw_display)) = trimmed.split_once('\t') else {
            continue;
        };
        let model_id = raw_id.trim();
        let display_name = raw_display.trim();
        if model_id.is_empty() || display_name.is_empty() {
            continue;
        }

        if let Some((base_id, base_display, effort)) = split_effort_entry(model_id, display_name) {
            if let Some(&idx) = index_by_id.get(&base_id) {
                let family = &mut families[idx];
                if !family.efforts.iter().any(|existing| existing == &effort) {
                    family.efforts.push(effort);
                }
            } else {
                let idx = families.len();
                index_by_id.insert(base_id.clone(), idx);
                families.push(FamilyAccumulator {
                    model_id: base_id,
                    display_name: base_display,
                    efforts: vec![effort.clone()],
                    default_effort: Some(effort),
                });
            }
        } else if !index_by_id.contains_key(model_id) {
            let idx = families.len();
            index_by_id.insert(model_id.to_owned(), idx);
            families.push(FamilyAccumulator {
                model_id: model_id.to_owned(),
                display_name: display_name.to_owned(),
                efforts: Vec::new(),
                default_effort: None,
            });
        }
    }

    families
        .into_iter()
        .map(|mut family| {
            family.efforts.sort_by_key(|effort| effort_rank(effort));
            ModelDescriptor {
                model_id: family.model_id,
                display_name: family.display_name,
                reasoning_efforts: family.efforts,
                default_reasoning_effort: family.default_effort,
            }
        })
        .collect()
}

/// Resolves a requested `(model, reasoning_effort)` pair into the ACP config values for
/// `configId="model"` and `configId="thought_level"`.
///
/// Accepts both grouped base ids (`gemini-4-neon` + `Some("high")`) and legacy effort-suffixed
/// slugs (`gemini-4-neon-high` + `None`). A sentinel default id keeps the agent's own default.
pub(crate) fn resolve_model_and_effort(
    requested_model: &str,
    requested_effort: Option<&str>,
) -> (Option<String>, Option<String>) {
    let trimmed_model = requested_model.trim();
    let explicit_effort = requested_effort
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_ascii_lowercase);

    if trimmed_model.is_empty()
        || trimmed_model == "antigravity/default"
        || trimmed_model == "default"
    {
        return (None, explicit_effort);
    }

    if let Some((base_id, inferred_effort)) = split_effort_slug(trimmed_model) {
        return (Some(base_id), explicit_effort.or(Some(inferred_effort)));
    }

    (Some(trimmed_model.to_owned()), explicit_effort)
}

/// Builds the argument list for launching `agy acp` under `permission_mode`.
pub(crate) fn acp_launch_args(
    base_args: &[String],
    permission_mode: PermissionMode,
) -> Vec<String> {
    let mut args = base_args.to_vec();
    if permission_mode == PermissionMode::FullAccess
        && !args
            .iter()
            .any(|arg| arg == "--dangerously-skip-permissions")
    {
        args.push("--dangerously-skip-permissions".to_owned());
    }
    args
}

/// Splits an effort-suffixed catalog line into `(base_id, base_display, effort)` when both the
/// slug suffix and display suffix name the same effort level.
fn split_effort_entry(model_id: &str, display_name: &str) -> Option<(String, String, String)> {
    let (base_id, effort) = split_effort_slug(model_id)?;
    let open = display_name.rfind(" (")?;
    if !display_name.ends_with(')') {
        return None;
    }
    let paren = display_name[open + 2..display_name.len() - 1].trim();
    if !paren.eq_ignore_ascii_case(&effort) {
        return None;
    }
    let base_display = display_name[..open].trim();
    if base_display.is_empty() {
        return None;
    }
    Some((base_id, base_display.to_owned(), effort))
}

fn split_effort_slug(model_id: &str) -> Option<(String, String)> {
    let (base, suffix) = model_id.rsplit_once('-')?;
    if base.is_empty() {
        return None;
    }
    let normalized = suffix.to_ascii_lowercase();
    EFFORT_ORDER
        .iter()
        .any(|known| *known == normalized)
        .then(|| (base.to_owned(), normalized))
}

fn effort_rank(effort: &str) -> usize {
    EFFORT_ORDER
        .iter()
        .position(|known| *known == effort)
        .unwrap_or(EFFORT_ORDER.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_effort_suffixed_models_and_preserves_non_effort_variants() {
        let sample = "\
gemini-4-neon-high\tGemini 4 Neon (High)
gemini-4-neon-xhigh\tGemini 4 Neon (XHigh)
gemini-4-neon-medium\tGemini 4 Neon (Medium)
gemini-4-neon-low\tGemini 4 Neon (Low)
gemini-4-carbon-medium\tGemini 4 Carbon (Medium)
gemini-4-carbon-high\tGemini 4 Carbon (High)
gemini-4-carbon-low\tGemini 4 Carbon (Low)
gemini-pro-orchestrator-neon\tOrchestrator (Neon)
gemini-pro-orchestrator\tOrchestrator (Carbon)
claude-opus-5-5-low\tClaude Opus 5.5 (Low)
claude-opus-5-5-medium\tClaude Opus 5.5 (Medium)
claude-opus-5-5-high\tClaude Opus 5.5 (High)
";
        let models = parse_models_output(sample);
        assert_eq!(models.len(), 5);

        assert_eq!(models[0].model_id, "gemini-4-neon");
        assert_eq!(models[0].display_name, "Gemini 4 Neon");
        assert_eq!(
            models[0].reasoning_efforts,
            vec!["low", "medium", "high", "xhigh"]
        );
        assert_eq!(models[0].default_reasoning_effort.as_deref(), Some("high"));

        assert_eq!(models[1].model_id, "gemini-4-carbon");
        assert_eq!(models[1].reasoning_efforts, vec!["low", "medium", "high"]);
        assert_eq!(
            models[1].default_reasoning_effort.as_deref(),
            Some("medium")
        );

        assert_eq!(models[2].model_id, "gemini-pro-orchestrator-neon");
        assert_eq!(models[2].display_name, "Orchestrator (Neon)");
        assert!(models[2].reasoning_efforts.is_empty());

        assert_eq!(models[3].model_id, "gemini-pro-orchestrator");
        assert_eq!(models[3].display_name, "Orchestrator (Carbon)");

        assert_eq!(models[4].model_id, "claude-opus-5-5");
        assert_eq!(models[4].display_name, "Claude Opus 5.5");
        assert_eq!(models[4].reasoning_efforts, vec!["low", "medium", "high"]);
    }

    #[test]
    fn resolves_base_and_legacy_suffixed_model_requests() {
        assert_eq!(
            resolve_model_and_effort("gemini-4-neon", Some("xhigh")),
            (Some("gemini-4-neon".to_owned()), Some("xhigh".to_owned()))
        );
        assert_eq!(
            resolve_model_and_effort("gemini-4-neon-high", None),
            (Some("gemini-4-neon".to_owned()), Some("high".to_owned()))
        );
        assert_eq!(
            resolve_model_and_effort("gemini-4-neon-high", Some("low")),
            (Some("gemini-4-neon".to_owned()), Some("low".to_owned()))
        );
        assert_eq!(
            resolve_model_and_effort("antigravity/default", None),
            (None, None)
        );
    }

    #[test]
    fn parses_version_output() {
        assert_eq!(parse_version("1.5.27\n").as_deref(), Some("1.5.27"));
        assert_eq!(parse_version("agy v1.5.28\n").as_deref(), Some("1.5.28"));
    }
}
