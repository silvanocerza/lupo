//! API credential resolution.
//!
//! A configured API key can be a literal value or reference an environment
//! variable with `$VAR` / `${VAR}`. Running a command (`!command`, as Pi
//! supports) is not implemented yet.

use std::env;

/// Errors resolving a credential.
#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    /// The referenced environment variable is unset or empty.
    #[error("environment variable `{0}` is not set")]
    MissingEnv(String),
    /// The resolved credential is empty.
    #[error("credential is empty")]
    Empty,
}

/// Resolve a configured API key to its value.
pub fn resolve_api_key(raw: &str) -> Result<String, CredentialError> {
    let trimmed = raw.trim();
    let value = if let Some(var) = braced_variable(trimmed) {
        env_value(var)?
    } else if let Some(var) = trimmed.strip_prefix('$') {
        env_value(var)?
    } else {
        trimmed.to_string()
    };

    if value.is_empty() {
        return Err(CredentialError::Empty);
    }
    Ok(value)
}

fn braced_variable(value: &str) -> Option<&str> {
    value
        .strip_prefix("${")
        .and_then(|inner| inner.strip_suffix('}'))
}

fn env_value(var: &str) -> Result<String, CredentialError> {
    match env::var(var) {
        Ok(value) if !value.is_empty() => Ok(value),
        _ => Err(CredentialError::MissingEnv(var.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_value_is_returned() {
        assert_eq!(resolve_api_key("sk-123").unwrap(), "sk-123");
    }

    #[test]
    fn resolves_from_environment() {
        // `HOME` is set in every supported environment; use it as a live var.
        let home = env::var("HOME").unwrap();
        assert_eq!(resolve_api_key("$HOME").unwrap(), home);
        assert_eq!(resolve_api_key("${HOME}").unwrap(), home);
    }

    #[test]
    fn missing_environment_variable_errors() {
        let err = resolve_api_key("$LUPO_DEFINITELY_UNSET_VAR").unwrap_err();
        assert!(matches!(err, CredentialError::MissingEnv(_)));
    }

    #[test]
    fn empty_value_errors() {
        assert!(matches!(
            resolve_api_key("").unwrap_err(),
            CredentialError::Empty
        ));
    }
}
