//! Recognises standalone `squire action <plugin.action> …` invocations so
//! recorded `shell` calls keep plugin icons, action labels, and parallel
//! read-only batching when the command is a single clean Plugin Action call.

use crate::plugins::PluginCatalog;

/// Metadata resolved when a `shell` command is a standalone
/// `squire action <plugin.action> …` invocation against a known Action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PluginTarget {
    pub plugin_id: String,
    pub action_id: String,
    pub action_name: String,
    pub mutative: bool,
}

/// Checks whether `command` is a standalone `squire action <plugin.action> …`
/// invocation (no unquoted shell metacharacters, no command substitution) whose
/// target exists in `catalog`.
pub(crate) fn plugin_target(catalog: &PluginCatalog, command: &str) -> Option<PluginTarget> {
    let action_id = parse_standalone_action_id(command)?;
    let (plugin_id, action_name) = action_id.split_once('.')?;
    let (plugin, action) = crate::plugins::find_action(catalog, plugin_id, action_name)?;
    // Disabled plugins/actions fail at dispatch; keep them serialized as writes
    // so they never cross a write boundary.
    let mutative = if plugin.enabled && action.enabled {
        action.mutative
    } else {
        true
    };
    Some(PluginTarget {
        plugin_id: plugin.id.clone(),
        action_id: action.id.clone(),
        action_name: action.name.clone(),
        mutative,
    })
}

/// Pure lexical check for a standalone `squire action <plugin.action> …`
/// invocation without consulting the plugin catalog.
fn parse_standalone_action_id(command: &str) -> Option<String> {
    let tokens = tokenize_simple_command(command)?;
    if tokens.len() < 3 {
        return None;
    }
    if tokens[0] != "squire" || tokens[1] != "action" {
        return None;
    }
    let target = &tokens[2];
    if target.starts_with('-') || matches!(target.as_str(), "list" | "search" | "help") {
        return None;
    }
    // `squire action <plugin.action> --help` is a help query, not an invocation.
    if tokens[3..].iter().any(|arg| arg == "--help" || arg == "-h") {
        return None;
    }
    let (plugin_id, action_name) = target.split_once('.')?;
    if plugin_id.is_empty() || action_name.is_empty() || action_name.contains('.') {
        return None;
    }
    Some(target.clone())
}

/// Splits a simple shell command into tokens, returning `None` if it contains
/// any unquoted shell metacharacters (`;`, `|`, `&`, `>`, `<`, `(`, `)`, `` ` ``,
/// newlines), unescaped `$(` or `` ` `` inside double quotes, or unclosed quotes.
fn tokenize_simple_command(input: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            ' ' | '\t' => {
                if in_token {
                    tokens.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            // Any unquoted command separator, pipeline, background, redirect,
            // subshell, or backtick disqualifies the command from being standalone.
            ';' | '|' | '&' | '>' | '<' | '(' | ')' | '`' | '\n' | '\r' => return None,
            '$' => {
                if matches!(chars.peek(), Some('(')) {
                    return None;
                }
                in_token = true;
                current.push('$');
            }
            '\\' => {
                let escaped = chars.next()?;
                if escaped != '\n' {
                    in_token = true;
                    current.push(escaped);
                }
            }
            '\'' => {
                in_token = true;
                let mut closed = false;
                for inner in chars.by_ref() {
                    if inner == '\'' {
                        closed = true;
                        break;
                    }
                    current.push(inner);
                }
                if !closed {
                    return None;
                }
            }
            '"' => {
                in_token = true;
                let mut closed = false;
                while let Some(inner) = chars.next() {
                    match inner {
                        '"' => {
                            closed = true;
                            break;
                        }
                        '\\' => {
                            let escaped = chars.next()?;
                            match escaped {
                                '"' | '\\' | '$' | '`' => current.push(escaped),
                                '\n' => {}
                                other => {
                                    current.push('\\');
                                    current.push(other);
                                }
                            }
                        }
                        '`' => return None,
                        '$' => {
                            if matches!(chars.peek(), Some('(')) {
                                return None;
                            }
                            current.push('$');
                        }
                        other => current.push(other),
                    }
                }
                if !closed {
                    return None;
                }
            }
            other => {
                in_token = true;
                current.push(other);
            }
        }
    }

    if in_token {
        tokens.push(current);
    }
    Some(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::test_fixtures::gmail_catalog;

    #[test]
    fn standalone_squire_action_matches_known_actions_and_mutative_flag() {
        let catalog = gmail_catalog();

        let read = plugin_target(
            &catalog,
            r#"squire action gmail.search_messages '{"query":"from:a; b | c > d $(nope)"}'"#,
        )
        .unwrap();
        assert_eq!(read.plugin_id, "gmail");
        assert_eq!(read.action_id, "gmail.search_messages");
        assert_eq!(read.action_name, "search_messages");
        assert!(!read.mutative);

        let write = plugin_target(
            &catalog,
            r#"  squire   action   gmail.send_message  "{\"to\":\"a@b.com\"}" "#,
        )
        .unwrap();
        assert_eq!(write.plugin_id, "gmail");
        assert_eq!(write.action_id, "gmail.send_message");
        assert!(write.mutative);

        let no_args = plugin_target(&catalog, "squire action gmail.search_messages").unwrap();
        assert_eq!(no_args.action_id, "gmail.search_messages");
    }

    #[test]
    fn pipes_chains_redirects_subshells_and_non_squire_commands_return_none() {
        let catalog = gmail_catalog();
        let rejected = [
            "squire action gmail.search_messages '{}' | jq .",
            "squire action gmail.search_messages '{}' && echo done",
            "squire action gmail.search_messages '{}' || true",
            "squire action gmail.search_messages '{}' ; ls",
            "squire action gmail.search_messages '{}' > out.json",
            "squire action gmail.search_messages '{}' < in.json",
            "squire action gmail.search_messages <<'EOF'\n{}\nEOF",
            "squire action gmail.search_messages '{}' &",
            "squire action gmail.search_messages \"$(cat args.json)\"",
            "squire action gmail.search_messages \"`cat args.json`\"",
            "squire action gmail.search_messages $(cat args.json)",
            "squire action gmail.search_messages '{}'\necho hi",
            "squire action list",
            "squire action list gmail",
            "squire action search email",
            "squire action help gmail.search_messages",
            "squire action gmail.search_messages --help",
            "squire action unknown.action '{}'",
            "cargo test",
            "echo squire action gmail.search_messages",
        ];
        for command in rejected {
            assert!(
                plugin_target(&catalog, command).is_none(),
                "expected None for command: {command}"
            );
        }
    }
}
