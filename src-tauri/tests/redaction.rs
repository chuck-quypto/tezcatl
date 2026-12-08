use tezcatl_lib::redaction::{unmasked_secret, Redactor};

// Fake secrets are assembled at runtime so no literal token sits in the repository.
fn fake(prefix: &str, body: char, length: usize) -> String {
    format!("{prefix}{}", body.to_string().repeat(length))
}

// Real keys mix cases and digits; a uniform body would read as an ordinary word.
fn mixed(prefix: &str, length: usize) -> String {
    format!(
        "{prefix}{}",
        "aB3"
            .repeat(length)
            .chars()
            .take(length)
            .collect::<String>()
    )
}

fn mask(text: &str) -> String {
    Redactor::default().mask(text)
}

#[test]
fn provider_tokens_are_replaced_whole_with_their_kind() {
    let cases = [
        (fake("sk-ant-api03-", 'a', 40), "anthropic-key"),
        (mixed("sk-proj-", 40), "openai-key"),
        (mixed("glpat-", 20), "gitlab-token"),
        (
            format!("SG.{}.{}", mixed("", 22), mixed("", 43)),
            "sendgrid-key",
        ),
        (
            format!(
                "https://hooks.slack.com/services/T{0}/B{0}/{1}",
                "0".repeat(8),
                mixed("", 24)
            ),
            "slack-webhook",
        ),
        (fake(&format!("gh{}_", 'p'), 'c', 36), "github-token"),
        (fake("github_pat_", 'd', 40), "github-token"),
        (fake("AKIA", 'Q', 16), "aws-access-key"),
        (fake("AIza", 'e', 35), "google-api-key"),
        (fake(&format!("xo{}b-", 'x'), 'f', 30), "slack-token"),
        (fake(&format!("sk_{}_", "live"), 'g', 24), "stripe-key"),
        (fake("npm_", 'h', 36), "npm-token"),
        (fake("hf_", 'i', 34), "huggingface-token"),
        (
            format!(
                "eyJ{}.eyJ{}.{}",
                "j".repeat(20),
                "k".repeat(20),
                "l".repeat(20)
            ),
            "jwt",
        ),
    ];
    for (secret, kind) in cases {
        let text = format!("use {secret} now");
        assert_eq!(mask(&text), format!("use [REDACTED:{kind}] now"), "{kind}");
    }
}

#[test]
fn private_keys_bearer_headers_and_url_passwords_are_mask() {
    let key = format!(
        "-----BEGIN OPENSSH PRIVATE KEY-----\n{}\n-----END OPENSSH PRIVATE KEY-----", // gitleaks:allow (synthetic fixture)
        "m".repeat(64)
    );
    assert_eq!(
        mask(&format!("key:\n{key}\nafter")),
        "key:\n[REDACTED:private-key]\nafter"
    );
    let truncated = format!("-----BEGIN RSA PRIVATE KEY-----\n{}", "n".repeat(64));
    assert_eq!(
        mask(&format!("cut {truncated}")),
        "cut [REDACTED:private-key]"
    );
    assert_eq!(
        mask(&format!("Authorization: Bearer {}", "o".repeat(32))),
        "Authorization: Bearer [REDACTED:bearer-token]"
    );
    assert_eq!(
        mask("authorization: Basic dXNlcjpodW50ZXIy"),
        "authorization: Basic [REDACTED:bearer-token]"
    );
    assert_eq!(
        mask("clone postgres://admin:hunter2pass@db.local/app"),
        "clone postgres://admin:[REDACTED:url-password]@db.local/app"
    );
    let certificate = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----";
    assert_eq!(mask(certificate), certificate);
}

#[test]
fn secret_looking_assignments_keep_their_key_and_lose_their_value() {
    for (text, expected) in [
        ("API_KEY=abc123def456", "API_KEY=[REDACTED:secret-value]"), // gitleaks:allow (synthetic fixture)
        (
            "DB_PASSWORD=supersecret",
            "DB_PASSWORD=[REDACTED:secret-value]",
        ),
        (
            r#"{"password": "correct horse battery"}"#,
            r#"{"password": [REDACTED:secret-value]}"#,
        ),
        (
            r#"{\"client_secret\": \"q8w7e6r5t4\"}"#,
            r#"{\"client_secret\": [REDACTED:secret-value]}"#,
        ),
    ] {
        assert_eq!(mask(text), expected, "{text}");
    }
}

#[test]
fn code_and_usage_numbers_near_secret_words_are_left_alone() {
    for text in [
        "max_tokens: 4096",
        "input_tokens=123456",
        "password: string",
        "token = compute_token(text)",
        "const apiKey = process.env.API_KEY",
        "tokens: Vec<String>",
        "secret_name = SECRET_NAME",
        "token = access_token",
        r#"password = "${DB_PASSWORD}""#,
        "The token budget was fine.",
        "Basic internationalization works.",
    ] {
        assert_eq!(mask(text), text, "{text}");
    }
}

#[test]
fn masking_is_idempotent_and_counted_for_the_preview_notice() {
    let token = fake(&format!("gh{}_", 'p'), 'c', 36);
    let text = format!(
        "{token} and {token}; Bearer {}; API_KEY=abc123def456", // gitleaks:allow (synthetic fixture)
        "o".repeat(32)
    );
    let mut redactor = Redactor::default();
    let once = redactor.mask(&text);
    assert_eq!(
        redactor.notice().unwrap(),
        "Masked before sending: GitHub token ×2, bearer token ×1, secret value ×1."
    );
    let mut again = Redactor::default();
    assert_eq!(again.mask(&once), once);
    assert!(again.notice().is_none());
}

#[test]
fn masking_counts_survive_every_split_of_a_multi_excerpt_request() {
    use tezcatl_lib::redaction::{merge, notice, Masked};
    let token = fake(&format!("gh{}_", 'p'), 'c', 36);
    let excerpts = [
        token.clone(),
        fake("Bearer ", 'q', 32),
        "plain text".into(),
        token,
    ];
    for split in 0..=excerpts.len() {
        let mut counts = Masked::new();
        for source in [&excerpts[..split], &excerpts[split..]] {
            let mut redactor = Redactor::default();
            for excerpt in source {
                assert_eq!(unmasked_secret(&redactor.mask(excerpt)), None);
            }
            merge(&mut counts, &redactor.into_counts());
        }
        assert_eq!(
            notice(&counts).as_deref(),
            Some("Masked before sending: GitHub token ×2, bearer token ×1."),
            "split at {split}"
        );
    }
}

#[test]
fn the_outbound_guard_finds_strong_tokens_even_inside_serialized_json() {
    let token = fake("sk-ant-api03-", 'a', 40);
    let request =
        serde_json::to_string(&serde_json::json!({ "text": format!("key {token}") })).unwrap();
    assert_eq!(unmasked_secret(&request), Some("anthropic-key"));
    let safe = serde_json::to_string(&serde_json::json!({ "text": mask(&format!("key {token}")), "prefixHash": "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08" }))
        .unwrap();
    assert_eq!(unmasked_secret(&safe), None);
    assert_eq!(unmasked_secret("password = hunter2pass"), None);
}

#[test]
fn the_mask_and_guard_cover_short_url_passwords_and_quoted_basic_headers() {
    for (text, expected, kind) in [
        (
            "HTTPS://alice:x@fixture.invalid/",
            "HTTPS://alice:[REDACTED:url-password]@fixture.invalid/",
            "url-password",
        ),
        (
            "sSh://:yz@fixture.invalid/",
            "sSh://:[REDACTED:url-password]@fixture.invalid/",
            "url-password",
        ),
        (
            r#"{ "Authorization" : "Basic eDp5" }"#,
            r#"{ "Authorization" : "Basic [REDACTED:bearer-token]" }"#,
            "bearer-token",
        ),
        (
            r#"{\"authorization\":\"bAsIc dXNlcjpodW50ZXIy\"}"#,
            r#"{\"authorization\":\"bAsIc [REDACTED:bearer-token]\"}"#,
            "bearer-token",
        ),
        (
            "{'authorization': 'Basic Og'}",
            "{'authorization': 'Basic [REDACTED:bearer-token]'}",
            "bearer-token",
        ),
    ] {
        let request = serde_json::to_string(&serde_json::json!({"title": text})).unwrap();
        assert_eq!(unmasked_secret(&request), Some(kind), "{text}");
        let masked = mask(text);
        assert_eq!(masked, expected);
        assert_eq!(mask(&masked), expected);
        assert_eq!(unmasked_secret(&masked), None);
    }
    for text in [
        "https://alice:@fixture.invalid/",
        "https://fixture.invalid:80/?q=a@b",
    ] {
        assert_eq!(mask(text), text);
        assert_eq!(unmasked_secret(text), None);
    }
}

#[test]
fn cloud_connection_strings_env_names_and_command_lines_are_masked() {
    for (text, expected) in [
        (
            "DefaultEndpointsProtocol=https;AccountName=fixture;AccountKey=q8w7e6r5t4y3==;EndpointSuffix=core.windows.net", // gitleaks:allow (synthetic fixture)
            "DefaultEndpointsProtocol=https;AccountName=fixture;AccountKey=[REDACTED:secret-value];EndpointSuffix=core.windows.net",
        ),
        (
            "https://fixture.blob.core.windows.net/c?sv=2024-01-01&sig=q8w7e6r5t4y3%2Bz&se=1",
            "https://fixture.blob.core.windows.net/c?sv=2024-01-01&sig=[REDACTED:secret-value]&se=1",
        ),
        ("DB_PASS=hunter2pass", "DB_PASS=[REDACTED:secret-value]"),
        ("Server=db;Pwd=hunter2pass;", "Server=db;Pwd=[REDACTED:secret-value];"),
        ("MYSQL_PWD=hunter2pass", "MYSQL_PWD=[REDACTED:secret-value]"),
        ("JWT_SIGNING_KEY=q8w7e6r5t4", "JWT_SIGNING_KEY=[REDACTED:secret-value]"),
        ("ENCRYPTION_KEY=q8w7e6r5t4", "ENCRYPTION_KEY=[REDACTED:secret-value]"),
        ("deploy --token q8w7e6r5t4y3 --yes", "deploy --token [REDACTED:secret-value] --yes"),
        ("login --password=hunter2pass", "login --password=[REDACTED:secret-value]"),
        ("setx API_KEY q8w7e6r5t4y3", "setx API_KEY [REDACTED:secret-value]"),
        (
            "authorization: bearer q8w7e6r5t4y3u2i1o0",
            "authorization: bearer [REDACTED:bearer-token]",
        ),
    ] {
        assert_eq!(mask(text), expected, "{text}");
    }
}

#[test]
fn a_token_after_an_escaped_newline_is_masked_and_caught_by_the_guard() {
    let token = fake(&format!("gh{}_", 'p'), 'c', 36);
    // A transcript can hold escaped JSON, where a token follows a literal backslash-n.
    assert_eq!(
        mask(&format!(r#"{{\"log\":\"line\n{token}\"}}"#)),
        r#"{\"log\":\"line\n[REDACTED:github-token]\"}"#
    );
    let request =
        serde_json::to_string(&serde_json::json!({ "text": format!("first\n{token}") })).unwrap();
    assert_eq!(unmasked_secret(&request), Some("github-token"));
}

#[test]
fn underscore_delimited_credentials_are_masked_and_caught_by_the_guard() {
    let token = fake("ghp_", 'c', 36);
    let markdown = format!("Rotate _{token}_ before launch.");
    assert_eq!(unmasked_secret(&markdown), Some("github-token"));
    let masked = mask(&markdown);
    assert_eq!(masked, "Rotate _[REDACTED:github-token]_ before launch.");
    assert_eq!(unmasked_secret(&masked), None);
}

#[test]
fn types_identifiers_prose_and_metadata_near_secret_words_are_left_alone() {
    for text in [
        "token: AccessToken",
        "secret: SecretString",
        "credentials: AwsCredentials",
        "token_usage: TokenUsage",
        "const token = getToken;",
        "Token: expired",
        r#""tokenizer": "cl100k_base""#,
        "token_endpoint=https://login.example.com/oauth2/token",
        "SECRET_NAME=prod-db-password",
        "pip install sk-learn-extra-utilities-package",
        "compass_heading=northwest",
    ] {
        assert_eq!(mask(text), text, "{text}");
        assert_eq!(unmasked_secret(text), None, "{text}");
    }
}
