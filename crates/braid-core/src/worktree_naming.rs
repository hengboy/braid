//! Branch and worktree naming rules for managed worktrees.
//!
//! A new thread's worktree starts with a deterministic placeholder branch
//! `other/<short thread id>` and a directory derived from that branch. Once a model generates a
//! readable branch name, the branch and directory are renamed once and never follow later title
//! edits. The naming prompt asks for one of a small set of category prefixes plus an English
//! kebab-case slug.

/// Category prefixes accepted in a generated branch name.
pub const CATEGORIES: [&str; 7] = [
    "fix", "feature", "refactor", "docs", "test", "chore", "other",
];
/// Category used before a model-generated name arrives.
pub const PLACEHOLDER_CATEGORY: &str = "other";
/// Characters kept from a generated slug.
pub const MAX_SLUG_CHARS: usize = 40;
/// Words kept from a generated slug.
pub const MAX_SLUG_WORDS: usize = 4;
/// Characters of each message included in the naming prompt.
const PROMPT_EXCERPT_CHARS: usize = 2000;

/// Deterministic placeholder branch for a thread that has no generated name yet.
pub fn placeholder_branch_name(thread_id: &str) -> String {
    let alphanumeric: String = thread_id
        .chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .map(|character| character.to_ascii_lowercase())
        .collect();
    let start = alphanumeric.len().saturating_sub(6);
    format!("{PLACEHOLDER_CATEGORY}/{}", &alphanumeric[start..])
}

/// Whether `branch_name` is still the placeholder derived from `thread_id`.
pub fn is_placeholder_branch_name(thread_id: &str, branch_name: &str) -> bool {
    branch_name == placeholder_branch_name(thread_id)
}

/// Managed directory name for a branch: the branch with every `/` replaced by `-`.
pub fn worktree_directory_name(branch_name: &str) -> String {
    branch_name.replace('/', "-")
}

/// Prompt asking a fast model to name the branch for one task.
pub fn branch_name_prompt(user_message: &str, assistant_message: Option<&str>) -> String {
    let mut prompt = String::from(
        "Generate a short Git branch name that summarizes the coding task described below.\n\
         Use the format `<category>/<slug>` where `<category>` is one of \
         `fix`, `feature`, `refactor`, `docs`, `test`, `chore`, `other`.\n\
         Choose `fix` for bug fixes, `feature` for new behavior or capability, `refactor` for \
         restructuring without behavior change, `docs` for documentation, `test` for tests, \
         `chore` for maintenance, and `other` when none fits.\n\
         Write the slug in English: lowercase ASCII letters, digits and single hyphens only, at \
         most four words, describing the task. Translate non-English requests into English.\n\
         Output ONLY the branch name on a single line, with no quotes, markdown or explanation.\n\n\
         User request:\n",
    );
    prompt.push_str(&excerpt(user_message));
    if let Some(assistant) = assistant_message
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        prompt.push_str("\n\nAgent's initial response:\n");
        prompt.push_str(&excerpt(assistant));
    }
    prompt
}

/// Turn raw model output into a validated `<category>/<slug>` branch name.
///
/// Only the first non-empty line participates. Common category synonyms are folded into the
/// supported set, and a single leading path-like wrapper, quotes or backticks are stripped. A
/// result without a usable ASCII slug returns `None`, so the caller keeps the placeholder and can
/// try again on a later turn.
pub fn normalize_branch_name(raw: &str) -> Option<String> {
    let line = raw.lines().map(str::trim).find(|line| !line.is_empty())?;
    let line = line
        .trim_matches(|character: char| {
            matches!(character, '`' | '"' | '\'' | '*' | '#' | ' ' | '\t')
        })
        .trim();
    if line.is_empty() {
        return None;
    }
    let (category, slug_source) = match line.split_once('/') {
        Some((category, slug)) => (category.trim().to_ascii_lowercase(), slug),
        None => (PLACEHOLDER_CATEGORY.to_owned(), line),
    };
    let category = match category.as_str() {
        "fix" | "bugfix" | "bug" => "fix",
        "feature" | "feat" => "feature",
        "refactor" | "refactoring" => "refactor",
        "docs" | "doc" | "documentation" => "docs",
        "test" | "tests" | "testing" => "test",
        "chore" | "chores" | "maintenance" => "chore",
        "other" | "misc" => "other",
        _ => return None,
    };
    let slug = slugify(slug_source);
    if slug.is_empty() {
        return None;
    }
    Some(format!("{category}/{slug}"))
}

fn excerpt(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(PROMPT_EXCERPT_CHARS).collect()
}

fn slugify(input: &str) -> String {
    let mut slug = String::new();
    let mut separator = false;
    let mut words = 0usize;
    for character in input.chars() {
        if character.is_ascii_alphanumeric() {
            if separator || slug.is_empty() {
                if !slug.is_empty() {
                    if words >= MAX_SLUG_WORDS || slug.len() + 1 >= MAX_SLUG_CHARS {
                        break;
                    }
                    slug.push('-');
                }
                words += 1;
                separator = false;
            }
            if slug.len() >= MAX_SLUG_CHARS {
                break;
            }
            slug.push(character.to_ascii_lowercase());
        } else {
            separator = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    slug
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_uses_the_last_six_alphanumerics() {
        let id = "01a29d0f-300c-7631-80a9-eb80458596d7";
        assert_eq!(placeholder_branch_name(id), "other/8596d7");
        assert!(is_placeholder_branch_name(id, "other/8596d7"));
        assert!(!is_placeholder_branch_name(id, "fix/login-bug"));
    }

    #[test]
    fn normalizes_generated_names() {
        assert_eq!(
            normalize_branch_name("fix/login bug\n"),
            Some("fix/login-bug".to_owned())
        );
        assert_eq!(
            normalize_branch_name("`feature/add-export_button`"),
            Some("feature/add-export-button".to_owned())
        );
        assert_eq!(
            normalize_branch_name("feat/support 中文 title"),
            Some("feature/support-title".to_owned())
        );
        assert_eq!(
            normalize_branch_name("one two three four five"),
            Some("other/one-two-three-four".to_owned())
        );
        assert_eq!(normalize_branch_name("修复登录报错"), None);
        assert_eq!(normalize_branch_name("unknown/name"), None);
        assert_eq!(normalize_branch_name(""), None);
    }

    #[test]
    fn slug_and_directory_match() {
        assert_eq!(worktree_directory_name("fix/login-bug"), "fix-login-bug");
    }
}
