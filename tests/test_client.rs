use clickup_cli::client::ClickUpClient;
use wiremock::matchers::{header, header_regex, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn test_client(server: &MockServer) -> ClickUpClient {
    ClickUpClient::new(
        &clickup_cli::auth_token::AuthToken::personal("pk_test_token"),
        30,
    )
    .unwrap()
    .with_base_url(&server.uri())
}

#[tokio::test]
async fn test_get_sends_auth_header() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .and(header("Authorization", "pk_test_token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"user": {}})))
        .expect(1)
        .mount(&server)
        .await;

    let client = test_client(&server).await;
    let result = client.get("/v2/user").await;
    assert!(result.is_ok());
}

#[tokio::test]
async fn test_401_returns_auth_error() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(
            ResponseTemplate::new(401).set_body_json(serde_json::json!({"err": "Token invalid"})),
        )
        .mount(&server)
        .await;

    let client = test_client(&server).await;
    let result = client.get("/v2/user").await;
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.exit_code(), 2);
}

#[tokio::test]
async fn test_404_returns_not_found() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/task/bad_id"))
        .respond_with(
            ResponseTemplate::new(404).set_body_json(serde_json::json!({"err": "Task not found"})),
        )
        .mount(&server)
        .await;

    let client = test_client(&server).await;
    let result = client.get("/v2/task/bad_id").await;
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().exit_code(), 3);
}

#[tokio::test]
async fn test_429_returns_rate_limited() {
    let server = MockServer::start().await;
    // Return 429 on both attempts (initial + one retry)
    Mock::given(method("GET"))
        .and(path("/v2/task/123"))
        .respond_with(
            ResponseTemplate::new(429).set_body_json(serde_json::json!({"err": "Rate limited"})),
        )
        .mount(&server)
        .await;

    let client = test_client(&server).await;
    let result = client.get("/v2/task/123").await;
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().exit_code(), 4);
}

#[tokio::test]
async fn test_post_sends_body() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/list/123/task"))
        .and(header("Content-Type", "application/json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"id": "abc"})))
        .expect(1)
        .mount(&server)
        .await;

    let client = test_client(&server).await;
    let body = serde_json::json!({"name": "Test Task"});
    let result = client.post("/v2/list/123/task", &body).await;
    assert!(result.is_ok());
}

#[tokio::test]
async fn test_500_returns_server_error() {
    let server = MockServer::start().await;
    // Return 500 on all retries (max_retries=3 means up to 4 attempts for 5xx)
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(
            ResponseTemplate::new(500).set_body_json(serde_json::json!({"err": "Internal"})),
        )
        .mount(&server)
        .await;

    let client = test_client(&server).await;
    let result = client.get("/v2/user").await;
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().exit_code(), 5);
}

#[tokio::test]
async fn exact_token_headers_for_requests_and_uploads() {
    use clickup_cli::auth_token::{AuthToken, TokenKind};
    for (kind, expected) in [
        (TokenKind::Personal, "fixture_token"),
        (TokenKind::Oauth, "Bearer fixture_token"),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v2/user"))
            .and(header("Authorization", expected))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"user":{}})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v2/task/1/attachment"))
            .and(header("Authorization", expected))
            .and(header_regex(
                "Content-Type",
                "^multipart/form-data; boundary=",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .expect(1)
            .mount(&server)
            .await;
        let client = ClickUpClient::new(
            &AuthToken {
                kind,
                token: "fixture_token".into(),
            },
            2,
        )
        .unwrap()
        .with_base_url(&server.uri());
        client.get("/v2/user").await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("test.txt");
        std::fs::write(&file, "fixture").unwrap();
        client
            .upload_file("/v2/task/1/attachment", &file)
            .await
            .unwrap();
        // Exactly one Authorization header, with the exact value, on both paths.
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        for request in &requests {
            let values: Vec<_> = request.headers.get_all("authorization").iter().collect();
            assert_eq!(values, [expected], "{} {}", request.method, request.url);
        }
    }
}

#[tokio::test]
async fn oauth_revocation_is_an_auth_error_for_requests_and_uploads() {
    use clickup_cli::auth_token::{AuthToken, TokenKind};
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(401))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401))
        .expect(1)
        .mount(&server)
        .await;
    let client = ClickUpClient::new(
        &AuthToken {
            kind: TokenKind::Oauth,
            token: "fixture".into(),
        },
        2,
    )
    .unwrap()
    .with_base_url(&server.uri());
    let error = client.get("/v2/user").await.unwrap_err();
    assert_eq!(error.exit_code(), 2);
    assert!(error.hint().unwrap().contains("auth login"));
    let file = tempfile::NamedTempFile::new().unwrap();
    assert_eq!(
        client
            .upload_file("/upload", file.path())
            .await
            .unwrap_err()
            .exit_code(),
        2
    );
}

#[test]
fn non_default_origin_ignores_path_and_trailing_slash() {
    use clickup_cli::client::non_default_origin;
    for same in [
        "https://api.clickup.com/api",
        "https://api.clickup.com/api/",
        "https://API.clickup.com:443/api",
    ] {
        assert_eq!(non_default_origin(same), None, "{same}");
    }
    assert_eq!(
        non_default_origin("http://api.clickup.com/api").as_deref(),
        Some("http://api.clickup.com")
    );
    assert_eq!(
        non_default_origin("http://127.0.0.1:8080/x").as_deref(),
        Some("http://127.0.0.1:8080")
    );
    assert_eq!(
        non_default_origin("not a url").as_deref(),
        Some("not a url")
    );
}
