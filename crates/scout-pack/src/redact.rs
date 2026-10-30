use regex::Regex;
use std::sync::OnceLock;

static REDACT_PATTERNS: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();

fn get_patterns() -> &'static Vec<(Regex, &'static str)> {
    REDACT_PATTERNS.get_or_init(|| {
        vec![
            // Private keys (PEM / OpenSSH / RSA / EC)
            (
                Regex::new(r"-----BEGIN [A-Z ]*PRIVATE KEY[^-]*-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----").unwrap(),
                "[REDACTED_PRIVATE_KEY]",
            ),
            // AWS Access Key ID
            (
                Regex::new(r"\b(AKIA|ABIA|ACCA|ASIA)[0-9A-Z]{16}\b").unwrap(),
                "[REDACTED_AWS_KEY]",
            ),
            // GitHub personal access tokens
            (
                Regex::new(r"\b(ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9_]{36,255}\b").unwrap(),
                "[REDACTED_GITHUB_TOKEN]",
            ),
            (
                Regex::new(r"\bgithub_pat_[A-Za-z0-9_]{22,}\b").unwrap(),
                "[REDACTED_GITHUB_TOKEN]",
            ),
            // JWT Tokens
            (
                Regex::new(r"\beyJ[A-Za-z0-9-_=]{10,}\.eyJ[A-Za-z0-9-_=]{10,}\.[A-Za-z0-9-_.+/=]{10,}\b").unwrap(),
                "[REDACTED_JWT_TOKEN]",
            ),
            // Connection string credentials
            (
                Regex::new(r"(?i)(password|pwd|secret)=([^;&\s]+)").unwrap(),
                "$1=[REDACTED_CREDENTIAL]",
            ),
            // Generic token / key assignments
            (
                Regex::new(r#"(?i)\b(api_key|apikey|secret_key|secretkey|auth_token|authtoken|bearer)\s*[:=]\s*["']?([A-Za-z0-9_\-\.]{16,})["']?"#).unwrap(),
                "$1=[REDACTED_SECRET]",
            ),
        ]
    })
}

/// Redact secrets, API keys, private certificates, JWT tokens, and passwords from input text.
pub fn redact_secrets(input: &str) -> String {
    let mut result = input.to_string();
    for (regex, replacement) in get_patterns() {
        if regex.is_match(&result) {
            result = regex.replace_all(&result, *replacement).to_string();
        }
    }
    result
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
