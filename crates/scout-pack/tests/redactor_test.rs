use scout_pack::{redact_secrets, AhoRedactor, RedactorConfig};

#[test]
fn test_redact_aws_access_key() {
    let input = "aws_access_key_id = AKIAIOSFODNN7EXAMPLE\n";
    let output = redact_secrets(input);
    assert!(!output.contains("AKIAIOSFODNN7EXAMPLE"));
    assert!(output.contains("[REDACTED_AWS_KEY]"));
}

#[test]
fn test_redact_github_pat_classic_and_fine_grained() {
    let classic = "Authorization: token ghp_111122223333444455556666777788889999\n";
    let fine_grained = "token github_pat_11AAAAAA22BBBBBB33CCCCCC44DDDDDD55EEEEEE66FFFFFF\n";

    let out_classic = redact_secrets(classic);
    let out_fine = redact_secrets(fine_grained);

    assert!(out_classic.contains("[REDACTED_GITHUB_TOKEN]"));
    assert!(!out_classic.contains("ghp_11112222"));

    assert!(out_fine.contains("[REDACTED_GITHUB_TOKEN]"));
    assert!(!out_fine.contains("github_pat_11AAAAAA"));
}

#[test]
fn test_redact_slack_and_stripe_ai_tokens() {
    let slack = "bot_token: xoxb-1234567890-abcdef123456-9999\n";
    let stripe = concat!("api_key = sk_", "live_51AbcdefGhi123456789012345\n");
    let openai = "Bearer sk-proj-abcdef1234567890abcdef1234567890\n";

    let out_slack = redact_secrets(slack);
    let out_stripe = redact_secrets(stripe);
    let out_openai = redact_secrets(openai);

    assert!(out_slack.contains("[REDACTED_SECRET]"));
    assert!(!out_slack.contains("xoxb-1234567890"));

    assert!(out_stripe.contains("[REDACTED_SECRET]"));
    assert!(!out_stripe.contains(concat!("sk_", "live_51Abcdef")));

    assert!(out_openai.contains("[REDACTED_SECRET]"));
    assert!(!out_openai.contains("sk-proj-abcdef"));
}

#[test]
fn test_redact_jwt_payload() {
    let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiaWF0IjoxNTE2MjM5MDIyfQ.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
    let input = format!("User session token: {}\n", jwt);
    let out = redact_secrets(&input);

    assert!(!out.contains("eyJhbGci"));
    assert!(out.contains("[REDACTED_JWT_TOKEN]"));
}

#[test]
fn test_redact_pem_private_keys() {
    let pem =
        "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA0Y...\n-----END RSA PRIVATE KEY-----\n";
    let out = redact_secrets(pem);

    assert!(!out.contains("MIIEowIBAAKCAQEA0Y"));
    assert!(out.contains("[REDACTED_PRIVATE_KEY]"));
}

#[test]
fn test_redact_connection_strings_and_passwords() {
    let input =
        "postgres://user:super_secret_pw_999@localhost:5432/db?password=another_secret_password";
    let out = redact_secrets(input);

    assert!(!out.contains("another_secret_password"));
    assert!(out.contains("[REDACTED_CREDENTIAL]"));
}

#[test]
fn test_custom_literal_redaction() {
    let mut config = RedactorConfig::default();
    config
        .custom_literals
        .push("MY_ENTERPRISE_API_SECRET_987".to_string());
    let redactor = AhoRedactor::with_config(config);

    let input = "Value is MY_ENTERPRISE_API_SECRET_987 for prod cluster.";
    let out = redactor.redact(input);

    assert!(!out.contains("MY_ENTERPRISE_API_SECRET_987"));
    assert!(out.contains("[REDACTED]"));
}

#[test]
fn test_clean_source_code_untouched() {
    let code = r#"
        pub fn add(a: usize, b: usize) -> usize {
            a + b
        }
    "#;
    assert_eq!(redact_secrets(code), code);
}
