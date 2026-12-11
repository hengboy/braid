//! Turns a composed prompt into the structured invocation OpenCode accepts.
//!
//! The workbench expands a picked skill or command into the harness token OpenCode shows a human:
//! `@skill-id` for a skill and `/command-name` for a command. OpenCode only loads a skill that is
//! named by a structured `skills` attachment, and only runs a command posted to
//! `/api/session/{id}/command`; a prompt body that carries just the token reaches the model as
//! ordinary text. This module maps the token back to the catalog entry the workbench picked, so the
//! adapter can send the structure the server expects.

use std::collections::HashSet;

use serde_json::{Value, json};

/// Skills and commands the turn's checkout and home directory expose to OpenCode.
#[derive(Default)]
pub struct Catalog {
    /// Skill ids, equal to the directory or file name OpenCode derives them from.
    pub skills: HashSet<String>,
    /// Command names, with nested directories joined by `/`.
    pub commands: HashSet<String>,
}

impl Catalog {
    /// Whether any prompt text could name an entry, so discovery is skipped for plain prose.
    pub fn may_invoke(text: &str) -> bool {
        text.starts_with('/') || text.contains('@')
    }
}

/// A leading slash command OpenCode runs instead of a plain prompt.
#[derive(Debug, PartialEq, Eq)]
pub struct CommandInvocation<'a> {
    /// Command name without the leading slash.
    pub name: &'a str,
    /// Arguments after the command and one separator, exactly as the server expects them.
    pub arguments: &'a str,
}

/// A delimited `@skill-id` mention and the range OpenCode records it at.
#[derive(Debug, PartialEq, Eq)]
pub struct SkillMention {
    /// Skill id the mention names.
    pub id: String,
    /// Start offset in UTF-16 code units, matching the JavaScript server.
    pub start: usize,
    /// End offset in UTF-16 code units, just past the mention.
    pub end: usize,
    /// Mention text including the `@`, such as `@bro`.
    pub text: String,
}

impl SkillMention {
    /// The `PromptInput.SkillAttachment` body for this mention.
    pub fn attachment(&self) -> Value {
        json!({
            "id": self.id,
            "mention": { "start": self.start, "end": self.end, "text": self.text },
        })
    }
}

/// Reads the command prompt text starts with, when it names a known command.
///
/// OpenCode treats a leading `/name` as a command and everything after one separator as its
/// arguments; an unknown name stays ordinary prompt text.
pub fn command<'a>(text: &'a str, catalog: &Catalog) -> Option<CommandInvocation<'a>> {
    let rest = text.strip_prefix('/')?;
    let head_end = rest
        .char_indices()
        .find(|(_, character)| character.is_whitespace())
        .map(|(index, _)| index)
        .unwrap_or(rest.len());
    let name = &rest[..head_end];
    if !catalog.commands.contains(name) {
        return None;
    }
    let after = &rest[head_end..];
    let arguments = after
        .chars()
        .next()
        .map(|separator| &after[separator.len_utf8()..])
        .unwrap_or(after);
    Some(CommandInvocation { name, arguments })
}

/// Collects the known `@skill-id` mentions in `text`, in order and without duplicates.
///
/// A mention only counts at the start of the text or after a non-name character, and only when the
/// whole name matches a known skill, so an email address or the prefix of a longer unknown name
/// never becomes an attachment.
pub fn skill_mentions(text: &str, catalog: &Catalog) -> Vec<SkillMention> {
    let mut mentions = Vec::new();
    let mut seen = HashSet::new();
    let mut index = 0;
    while index < text.len() {
        let Some(character) = text[index..].chars().next() else {
            break;
        };
        if character != '@' || !starts_a_mention(text, index) {
            index += character.len_utf8();
            continue;
        }
        let after = index + 1;
        let matched = catalog
            .skills
            .iter()
            .filter(|name| {
                let end = after + name.len();
                text[after..].starts_with(name.as_str())
                    && text[end..]
                        .chars()
                        .next()
                        .is_none_or(|next| !is_name_character(next))
            })
            .max_by_key(|name| name.len());
        let Some(name) = matched else {
            index += 1;
            continue;
        };
        let token = format!("@{name}");
        let end = after + name.len();
        if seen.insert(name.clone()) {
            mentions.push(SkillMention {
                id: name.clone(),
                start: utf16_len(&text[..index]),
                end: utf16_len(&text[..end]),
                text: token,
            });
        }
        index = end;
    }
    mentions
}

/// Whether the `@` at `index` begins a mention rather than sitting inside a word.
fn starts_a_mention(text: &str, index: usize) -> bool {
    text[..index]
        .chars()
        .next_back()
        .is_none_or(|previous| !is_name_character(previous))
}

/// Characters that continue a name, so a shorter known name never matches their prefix.
fn is_name_character(character: char) -> bool {
    character.is_alphanumeric() || matches!(character, '_' | '-' | '.' | ':' | '/')
}

/// Length of `text` in UTF-16 code units, the offset unit the TypeScript server counts.
fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

#[cfg(test)]
mod tests {
    use super::{Catalog, command, skill_mentions};

    fn catalog(skills: &[&str], commands: &[&str]) -> Catalog {
        Catalog {
            skills: skills.iter().map(|name| (*name).to_owned()).collect(),
            commands: commands.iter().map(|name| (*name).to_owned()).collect(),
        }
    }

    #[test]
    fn only_a_known_leading_slash_command_is_an_invocation() {
        let catalog = catalog(&[], &["review", "team/deploy"]);

        let review = command("/review --staged", &catalog).expect("known command");
        assert_eq!(review.name, "review");
        assert_eq!(review.arguments, "--staged");

        let deploy = command("/team/deploy now", &catalog).expect("nested command name");
        assert_eq!(deploy.name, "team/deploy");
        assert_eq!(deploy.arguments, "now");

        assert!(command("/unknown", &catalog).is_none());
        assert!(command("please /review", &catalog).is_none());
        assert!(command("@review", &catalog).is_none());
    }

    #[test]
    fn a_command_without_arguments_carries_an_empty_argument_text() {
        let catalog = catalog(&[], &["review"]);

        let review = command("/review", &catalog).expect("bare command");
        assert_eq!(review.arguments, "");
    }

    #[test]
    fn skill_mentions_record_utf16_offsets_and_the_visible_token() {
        let catalog = catalog(&["bro"], &[]);

        let mentions = skill_mentions("ask @bro now", &catalog);

        assert_eq!(mentions.len(), 1);
        assert_eq!(mentions[0].id, "bro");
        assert_eq!(mentions[0].text, "@bro");
        assert_eq!(mentions[0].start, 4);
        assert_eq!(mentions[0].end, 8);
    }

    #[test]
    fn emoji_before_a_mention_keeps_javascript_offsets() {
        let catalog = catalog(&["bro"], &[]);

        let mentions = skill_mentions("🙂 @bro", &catalog);

        assert_eq!(mentions[0].start, 3);
        assert_eq!(mentions[0].end, 7);
    }

    #[test]
    fn only_whole_known_names_become_attachments() {
        let catalog = catalog(&["bro", "bro.v2"], &[]);

        let mentions = skill_mentions("(@bro) @bro.v2 @brother user@bro", &catalog);

        assert_eq!(
            mentions
                .iter()
                .map(|mention| mention.id.as_str())
                .collect::<Vec<_>>(),
            vec!["bro", "bro.v2"]
        );
    }

    #[test]
    fn duplicate_mentions_attach_once_in_first_seen_order() {
        let catalog = catalog(&["a", "b"], &[]);

        let mentions = skill_mentions("@b then @a then @b", &catalog);

        assert_eq!(
            mentions
                .iter()
                .map(|mention| mention.id.as_str())
                .collect::<Vec<_>>(),
            vec!["b", "a"]
        );
    }
}
