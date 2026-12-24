//! A small YAML-frontmatter parser for Markdown resources.
//!
//! Resources (skills, commands, agents) are Markdown files that may start with a
//! `---` delimited frontmatter block. Only the scalar fields these resources use
//! are parsed: `key: value` pairs (optionally quoted), plus `|`/`>` block
//! scalars. Nested maps and lists are skipped. Files without frontmatter parse to
//! an empty field set with the whole input as the body.

use std::collections::BTreeMap;

/// A parsed Markdown document: frontmatter fields plus the body.
#[derive(Debug, Clone, PartialEq)]
pub struct Frontmatter {
    /// Scalar frontmatter fields.
    pub fields: BTreeMap<String, String>,
    /// Everything after the frontmatter block.
    pub body: String,
}

impl Frontmatter {
    /// Parse a document. Returns an empty field set if there is no frontmatter.
    pub fn parse(input: &str) -> Result<Self, FrontmatterError> {
        let lines: Vec<&str> = input.lines().collect();
        if lines.first().map(|line| line.trim()) != Some("---") {
            return Ok(Self {
                fields: BTreeMap::new(),
                body: input.to_string(),
            });
        }

        let end = lines
            .iter()
            .skip(1)
            .position(|line| line.trim() == "---")
            .map(|index| index + 1)
            .ok_or(FrontmatterError::Unterminated)?;

        let fields = parse_fields(&lines[1..end]);
        let body = lines[end + 1..].join("\n");
        Ok(Self { fields, body })
    }

    /// A field value, if present.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.fields.get(key).map(String::as_str)
    }

    /// Whether a boolean field is set to `true`.
    pub fn flag(&self, key: &str) -> bool {
        self.get(key).is_some_and(|value| value == "true")
    }

    /// A list field: an inline `[a, b]` or a whitespace-separated string.
    pub fn list(&self, key: &str) -> Vec<String> {
        let Some(value) = self.get(key) else {
            return Vec::new();
        };
        let value = value.trim();
        let inner = value
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .unwrap_or(value);
        inner
            .split(',')
            .flat_map(str::split_whitespace)
            .map(|item| item.trim_matches(['"', '\'']).to_string())
            .filter(|item| !item.is_empty())
            .collect()
    }
}

fn parse_fields(lines: &[&str]) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            index += 1;
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            index += 1;
            continue;
        };
        let key = key.trim().to_string();
        let value = value.trim();

        if value == "|" || value == ">" {
            let (block, next) = block_scalar(lines, index + 1, value == ">");
            fields.insert(key, block);
            index = next;
            continue;
        }
        if value.is_empty() {
            // A nested map or list; skip its indented block.
            index += 1;
            while index < lines.len() && is_indented(lines[index]) {
                index += 1;
            }
            continue;
        }
        fields.insert(key, unquote(value));
        index += 1;
    }
    fields
}

/// Collect an indented block scalar, joining lines with newlines (literal) or
/// spaces (folded).
fn block_scalar(lines: &[&str], start: usize, folded: bool) -> (String, usize) {
    let mut block: Vec<String> = Vec::new();
    let mut index = start;
    while index < lines.len() {
        let line = lines[index];
        if line.trim().is_empty() {
            block.push(String::new());
            index += 1;
            continue;
        }
        if !is_indented(line) {
            break;
        }
        block.push(line.trim_start().to_string());
        index += 1;
    }
    while block.last().is_some_and(String::is_empty) {
        block.pop();
    }
    let joined = if folded {
        block.join(" ")
    } else {
        block.join("\n")
    };
    (joined, index)
}

fn is_indented(line: &str) -> bool {
    line.starts_with(' ') || line.starts_with('\t')
}

fn unquote(value: &str) -> String {
    let bytes = value.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return value[1..value.len() - 1].to_string();
        }
    }
    value.to_string()
}

/// Errors parsing frontmatter.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrontmatterError {
    /// The frontmatter block was opened but never closed.
    #[error("frontmatter block is not terminated with `---`")]
    Unterminated,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_scalar_fields_and_body() {
        let input = "---\nname: pdf-tools\ndescription: \"Extract text\"\n---\n# Body\ntext";
        let frontmatter = Frontmatter::parse(input).unwrap();
        assert_eq!(frontmatter.get("name"), Some("pdf-tools"));
        assert_eq!(frontmatter.get("description"), Some("Extract text"));
        assert_eq!(frontmatter.body, "# Body\ntext");
    }

    #[test]
    fn no_frontmatter_yields_whole_body() {
        let frontmatter = Frontmatter::parse("# Just markdown").unwrap();
        assert!(frontmatter.fields.is_empty());
        assert_eq!(frontmatter.body, "# Just markdown");
    }

    #[test]
    fn parses_block_scalars() {
        let literal = "---\ndescription: |\n  line one\n  line two\n---\nbody";
        assert_eq!(
            Frontmatter::parse(literal).unwrap().get("description"),
            Some("line one\nline two")
        );

        let folded = "---\ndescription: >\n  line one\n  line two\n---\nbody";
        assert_eq!(
            Frontmatter::parse(folded).unwrap().get("description"),
            Some("line one line two")
        );
    }

    #[test]
    fn skips_nested_blocks_and_reads_flags() {
        let input =
            "---\nname: x\nmetadata:\n  owner: team\ndisable-model-invocation: true\n---\nbody";
        let frontmatter = Frontmatter::parse(input).unwrap();
        assert_eq!(frontmatter.get("name"), Some("x"));
        assert_eq!(frontmatter.get("metadata"), None);
        assert!(frontmatter.flag("disable-model-invocation"));
    }

    #[test]
    fn unterminated_frontmatter_errors() {
        assert_eq!(
            Frontmatter::parse("---\nname: x\nbody").unwrap_err(),
            FrontmatterError::Unterminated
        );
    }
}
