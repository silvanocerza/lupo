//! Argument substitution for slash commands and skills.
//!
//! Follows Claude Code's documented placeholders, shared by commands and
//! skills:
//!
//! - `$ARGUMENTS` — the arguments as typed
//! - `$ARGUMENTS[N]` — the argument at 0-based index `N`
//! - `$N` — shorthand for `$ARGUMENTS[N]`
//! - `$name` — a named argument declared in the frontmatter `arguments` list
//!
//! An indexed placeholder with no argument stays literal; a named placeholder
//! with no argument expands to an empty string. When no placeholder receives an
//! argument, `ARGUMENTS: <input>` is appended. A `\` before a placeholder
//! escapes it (`\$1.00`), while `\\$1` keeps the backslashes and expands `$1`.

/// Split a raw argument string the way Claude Code does: whitespace separates
/// arguments, and a quote at the *start* of an argument groups the rest, with
/// `\<quote>` escaping inside. An unmatched quote stays literal text.
pub fn split_arguments(input: &str) -> Vec<String> {
    let mut arguments = Vec::new();
    let mut chars = input.chars().peekable();
    while let Some(&first) = chars.peek() {
        if first.is_whitespace() {
            chars.next();
            continue;
        }
        if first == '"' || first == '\'' {
            chars.next();
            let mut value = String::new();
            let mut closed = false;
            while let Some(ch) = chars.next() {
                if ch == '\\' && chars.peek() == Some(&first) {
                    value.push(first);
                    chars.next();
                } else if ch == first {
                    closed = true;
                    break;
                } else {
                    value.push(ch);
                }
            }
            if closed {
                arguments.push(value);
            } else {
                let mut literal = String::from(first);
                literal.push_str(&value);
                arguments.push(literal);
            }
            continue;
        }
        let mut value = String::new();
        while let Some(&ch) = chars.peek() {
            if ch.is_whitespace() {
                break;
            }
            value.push(ch);
            chars.next();
        }
        arguments.push(value);
    }
    arguments
}

/// Expand `template` with the arguments in `input`.
///
/// `names` are the declared argument names, in positional order.
pub fn substitute(template: &str, input: &str, names: &[String]) -> String {
    let arguments = split_arguments(input);
    let chars: Vec<char> = template.chars().collect();
    let mut out = String::with_capacity(template.len());
    let mut received = false;
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '\\' if index + 1 < chars.len() => {
                let next = chars[index + 1];
                if next == '$' && expansion(&chars, index + 1, &arguments, input, names).is_some() {
                    out.push('$');
                    index += 2;
                } else if next == '\\' {
                    out.push_str("\\\\");
                    index += 2;
                } else {
                    out.push('\\');
                    index += 1;
                }
            }
            '$' => match expansion(&chars, index, &arguments, input, names) {
                Some(expansion) => {
                    out.push_str(&expansion.text);
                    received |= expansion.received;
                    index += expansion.len;
                }
                None => {
                    out.push('$');
                    index += 1;
                }
            },
            ch => {
                out.push(ch);
                index += 1;
            }
        }
    }
    if !received && !arguments.is_empty() {
        out.push_str("\n\nARGUMENTS: ");
        out.push_str(input.trim());
    }
    out
}

/// One `$` placeholder found in a template.
struct Expansion {
    /// The replacement text.
    text: String,
    /// How many template characters the placeholder spans.
    len: usize,
    /// Whether an argument was supplied for it.
    received: bool,
}

/// Match a placeholder starting at `start` (which must be a `$`).
fn expansion(
    chars: &[char],
    start: usize,
    arguments: &[String],
    input: &str,
    names: &[String],
) -> Option<Expansion> {
    if chars.get(start) != Some(&'$') {
        return None;
    }
    let mut index = start + 1;

    if matches_keyword(chars, index, "ARGUMENTS") {
        index += "ARGUMENTS".len();
        if chars.get(index) == Some(&'[') {
            let mut end = index + 1;
            let mut digits = String::new();
            while let Some(ch) = chars.get(end) {
                if ch.is_ascii_digit() {
                    digits.push(*ch);
                    end += 1;
                } else {
                    break;
                }
            }
            if chars.get(end) == Some(&']') && !digits.is_empty() {
                let len = end + 1 - start;
                let position = digits.parse().unwrap_or(usize::MAX);
                return Some(match arguments.get(position) {
                    Some(value) => Expansion {
                        text: value.clone(),
                        len,
                        received: true,
                    },
                    None => Expansion {
                        text: chars[start..=end].iter().collect(),
                        len,
                        received: false,
                    },
                });
            }
        }
        return Some(Expansion {
            text: input.trim().to_string(),
            len: index - start,
            received: !arguments.is_empty(),
        });
    }

    if chars.get(index).is_some_and(char::is_ascii_digit) {
        let mut end = index;
        let mut digits = String::new();
        while let Some(ch) = chars.get(end) {
            if ch.is_ascii_digit() {
                digits.push(*ch);
                end += 1;
            } else {
                break;
            }
        }
        let len = end - start;
        let position = digits.parse().unwrap_or(usize::MAX);
        return Some(match arguments.get(position) {
            Some(value) => Expansion {
                text: value.clone(),
                len,
                received: true,
            },
            None => Expansion {
                text: chars[start..end].iter().collect(),
                len,
                received: false,
            },
        });
    }

    if chars
        .get(index)
        .is_some_and(|ch| ch.is_alphabetic() || *ch == '_')
    {
        let mut end = index;
        let mut name = String::new();
        while let Some(ch) = chars.get(end) {
            if ch.is_alphanumeric() || *ch == '_' || *ch == '-' {
                name.push(*ch);
                end += 1;
            } else {
                break;
            }
        }
        if let Some(position) = names.iter().position(|candidate| candidate == &name) {
            return Some(Expansion {
                text: arguments.get(position).cloned().unwrap_or_default(),
                len: end - start,
                received: true,
            });
        }
        return None;
    }

    None
}

/// Whether `word` appears at `start`, not followed by more identifier text.
fn matches_keyword(chars: &[char], start: usize, word: &str) -> bool {
    let letters: Vec<char> = word.chars().collect();
    if chars.len() < start + letters.len() {
        return false;
    }
    if chars[start..start + letters.len()] != letters[..] {
        return false;
    }
    !chars
        .get(start + letters.len())
        .is_some_and(|ch| ch.is_alphanumeric() || *ch == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn splits_arguments_like_a_shell() {
        assert_eq!(split_arguments("a b c"), ["a", "b", "c"]);
        assert_eq!(
            split_arguments("\"hello world\" second"),
            ["hello world", "second"]
        );
        assert_eq!(split_arguments("doesn't"), ["doesn't"]);
        assert_eq!(
            split_arguments("\"the \\\"fast\\\" path\""),
            ["the \"fast\" path"]
        );
        assert_eq!(split_arguments("\"unclosed"), ["\"unclosed"]);
        assert_eq!(split_arguments("  spaced   out  "), ["spaced", "out"]);
    }

    #[test]
    fn expands_all_arguments() {
        assert_eq!(
            substitute("Fix issue $ARGUMENTS.", "123", &[]),
            "Fix issue 123."
        );
    }

    #[test]
    fn expands_positional_arguments() {
        let args = "SearchBar JavaScript TypeScript";
        assert_eq!(
            substitute("Migrate $0 from $1 to $2", args, &[]),
            "Migrate SearchBar from JavaScript to TypeScript"
        );
        assert_eq!(
            substitute("$ARGUMENTS[0] and $ARGUMENTS[1]", args, &[]),
            "SearchBar and JavaScript"
        );
    }

    #[test]
    fn expands_named_arguments() {
        let names = names(&["issue", "branch"]);
        assert_eq!(
            substitute("Fix $issue on $branch", "123 main", &names),
            "Fix 123 on main"
        );
    }

    #[test]
    fn missing_positional_stays_literal_but_missing_named_is_empty() {
        assert_eq!(substitute("$0/$1", "only", &[]), "only/$1");
        assert_eq!(
            substitute("[$issue][$branch]", "1", &names(&["issue", "branch"])),
            "[1][]"
        );
    }

    #[test]
    fn appends_arguments_when_no_placeholder_takes_them() {
        assert_eq!(
            substitute("Do the thing.", "extra", &[]),
            "Do the thing.\n\nARGUMENTS: extra"
        );
        assert_eq!(substitute("Do the thing.", "", &[]), "Do the thing.");
    }

    #[test]
    fn escapes_and_double_backslashes() {
        assert_eq!(substitute("costs \\$1.00", "", &[]), "costs $1.00");
        assert_eq!(substitute("\\\\$0", "x", &[]), "\\\\x");
        assert_eq!(substitute("\\$other", "", &[]), "\\$other");
    }

    #[test]
    fn does_not_rescan_inserted_text() {
        assert_eq!(
            substitute("Summarize $0", "\"$ARGUMENTS from yesterday\"", &[]),
            "Summarize $ARGUMENTS from yesterday"
        );
    }
}
