//! The keymap file: which key does which action, where (ADR 0057 and the Phase 7 brief's D11).
//!
//! [`Keymap::parse`] checks everything the file says that does not need a toolkit: the shape, that
//! each action and context is one the caller has, and that no key is bound twice in a context.
//! Whether a key is spelt in a way the toolkit reads is the toolkit's to say.

use std::collections::HashSet;

use serde::Deserialize;
use toml::Spanned;

use crate::error::{LayoutError, position};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    #[serde(default)]
    binding: Vec<Spanned<RawBinding>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBinding {
    key: Spanned<String>,
    action: Spanned<String>,
    context: Spanned<String>,
}

/// One key doing one action in one context, and where the file says so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// The key and its modifiers, as written: `secondary-f`.
    pub key: String,
    /// The id of the action it does.
    pub action: String,
    /// The id of the context it applies in.
    pub context: String,
    /// The line of the binding in the file, counting from 1.
    pub line: usize,
    /// The column, counting characters from 1.
    pub column: usize,
}

/// Every binding the file has, in its order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    /// The bindings.
    pub bindings: Vec<Binding>,
}

/// The keymap aeri writes when there is no keymap file, and never writes again.
pub const DEFAULT_KEYS: &str = include_str!("default-keys.toml");

impl Keymap {
    /// Reads `source` as a keymap whose actions are among `actions` and whose contexts are among
    /// `contexts`.
    ///
    /// # Errors
    ///
    /// [`LayoutError`], naming the line and column of the first thing wrong and how to fix it.
    pub fn parse(source: &str, actions: &[&str], contexts: &[&str]) -> Result<Self, LayoutError> {
        let raw: RawFile = toml::from_str(source).map_err(|error| {
            LayoutError::new(
                source,
                error.span().unwrap_or(0..0),
                error.message().to_owned(),
            )
        })?;
        let mut taken: HashSet<(String, String)> = HashSet::new();
        let mut bindings = Vec::with_capacity(raw.binding.len());
        for spanned in &raw.binding {
            let span = spanned.span();
            let at = |span: std::ops::Range<usize>, message: String| {
                LayoutError::new(source, span, message)
            };
            let RawBinding {
                key,
                action,
                context,
            } = spanned.as_ref();
            if key.as_ref().trim().is_empty() {
                return Err(at(key.span(), "a binding needs a key".to_owned()));
            }
            if !actions.contains(&action.as_ref().as_str()) {
                return Err(at(
                    action.span(),
                    format!(
                        "unknown action `{}`; the actions are {}",
                        action.as_ref(),
                        actions.join(", ")
                    ),
                ));
            }
            if !contexts.contains(&context.as_ref().as_str()) {
                return Err(at(
                    context.span(),
                    format!(
                        "unknown context `{}`; the contexts are {}",
                        context.as_ref(),
                        contexts.join(", ")
                    ),
                ));
            }
            if !taken.insert((key.as_ref().clone(), context.as_ref().clone())) {
                return Err(at(
                    key.span(),
                    format!(
                        "`{}` is bound twice in the {} context; remove one",
                        key.as_ref(),
                        context.as_ref()
                    ),
                ));
            }
            let (line, column) = position(source, span.start);
            bindings.push(Binding {
                key: key.as_ref().clone(),
                action: action.as_ref().clone(),
                context: context.as_ref().clone(),
                line,
                column,
            });
        }
        Ok(Self { bindings })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACTIONS: [&str; 2] = ["play", "stop"];
    const CONTEXTS: [&str; 2] = ["global", "text"];

    fn parse(source: &str) -> Result<Keymap, LayoutError> {
        Keymap::parse(source, &ACTIONS, &CONTEXTS)
    }

    fn binding(key: &str, action: &str, context: &str) -> String {
        format!("[[binding]]\nkey = \"{key}\"\naction = \"{action}\"\ncontext = \"{context}\"\n")
    }

    #[test]
    fn a_file_with_no_bindings_is_an_empty_keymap() {
        assert_eq!(parse("").expect("it parses").bindings, []);
    }

    #[test]
    fn bindings_are_read_in_order_with_where_each_is() {
        let source = format!(
            "{}\n{}",
            binding("space", "play", "global"),
            binding("x", "stop", "text")
        );

        let keymap = parse(&source).expect("it parses");

        assert_eq!(keymap.bindings.len(), 2);
        assert_eq!(
            keymap.bindings[0],
            Binding {
                key: "space".into(),
                action: "play".into(),
                context: "global".into(),
                line: 1,
                column: 1,
            }
        );
        assert_eq!(keymap.bindings[1].line, 6);
    }

    #[test]
    fn the_same_key_may_be_bound_in_two_contexts() {
        let source = format!(
            "{}{}",
            binding("x", "play", "global"),
            binding("x", "stop", "text")
        );

        assert!(parse(&source).is_ok());
    }

    #[test]
    fn a_key_bound_twice_in_a_context_is_refused_at_the_second() {
        let source = format!(
            "{}{}",
            binding("x", "play", "global"),
            binding("x", "stop", "global")
        );

        let error = parse(&source).expect_err("a conflict");

        assert_eq!(error.line, 6, "{error}");
        assert!(error.message.contains("bound twice"), "{error}");
    }

    #[test]
    fn an_unknown_action_names_the_ones_there_are() {
        let error = parse(&binding("x", "fly", "global")).expect_err("unknown");

        assert_eq!(error.line, 3);
        assert!(error.message.contains("`fly`") && error.message.contains("play, stop"));
    }

    #[test]
    fn an_unknown_context_names_the_ones_there_are() {
        let error = parse(&binding("x", "play", "everywhere")).expect_err("unknown");

        assert_eq!(error.line, 4);
        assert!(error.message.contains("global, text"), "{error}");
    }

    #[test]
    fn an_empty_key_is_refused() {
        let error = parse(&binding("  ", "play", "global")).expect_err("empty");

        assert!(error.message.contains("needs a key"), "{error}");
    }

    #[test]
    fn a_missing_field_and_an_unknown_one_are_errors() {
        assert!(parse("[[binding]]\nkey = \"x\"\naction = \"play\"\n").is_err());
        let extra = format!("{}colour = 3\n", binding("x", "play", "global"));
        assert!(
            parse(&extra)
                .expect_err("unknown key")
                .message
                .contains("colour")
        );
        assert!(parse("size = 3").is_err());
    }

    #[test]
    fn text_that_is_not_toml_is_an_error_at_its_line() {
        let error = parse("[[binding]\n").expect_err("not TOML");

        assert_eq!(error.line, 1);
    }
}
