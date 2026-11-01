//! Legacy secret redaction module.
//!
//! Delegates to [`crate::redactor::redact_secrets`], which implements single-pass
//! Aho-Corasick multi-pattern scanning.

/// Redact secrets, API keys, private certificates, JWT tokens, and passwords from input text.
pub fn redact_secrets(input: &str) -> String {
    crate::redactor::redact_secrets(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_redact_aws_key() {
        let input = "export AWS_ACCESS_KEY_ID=AKIAIOSFODNN7EXAMPLE\n";
        let redacted = redact_secrets(input);
        assert!(!redacted.contains("AKIAIOSFODNN7EXAMPLE"));
        assert!(redacted.contains("[REDACTED_AWS_KEY]"));
    }

    #[test]
    fn test_redact_github_token() {
        let input = "ghp_111122223333444455556666777788889999";
        let redacted = redact_secrets(input);
        assert!(!redacted.contains("ghp_11112222"));
        assert!(redacted.contains("[REDACTED_GITHUB_TOKEN]"));
    }

    #[test]
    fn test_redact_connection_string() {
        let input =
            "Server=myServerAddress;Database=myDataBase;Uid=myUsername;Pwd=mySecretPassword123;";
        let redacted = redact_secrets(input);
        assert!(!redacted.contains("mySecretPassword123"));
        assert!(redacted.contains("Pwd=[REDACTED_CREDENTIAL]"));
    }
}
