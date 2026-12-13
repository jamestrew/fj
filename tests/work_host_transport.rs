use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn context_uses_explicit_http_with_normalized_host_credentials() {
    let server = MockServer::start().await;
    let host = format!("localhost:{}", server.address().port());
    let url = format!("http://{host}");
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("fj");
    std::fs::create_dir(&config).unwrap();
    std::fs::write(
        config.join("hosts.toml"),
        format!("current = '{host}'\n[hosts.'{host}']\nweb_url = 'https://{host}'\n"),
    )
    .unwrap();
    std::fs::write(
        config.join("tokens.toml"),
        format!("[tokens]\n'{host}' = 'test-pat'\n"),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/repos/o/r"))
        .and(header("authorization", "token test-pat"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": 1, "name": "r", "full_name": "o/r",
            "owner": {"id": 2, "login": "o"},
            "html_url": "http://x/o/r", "clone_url": "http://x/o/r.git",
            "ssh_url": "git@x:o/r.git", "default_branch": "main",
            "updated_at": "2026-11-12T00:00:00Z"
        })))
        .expect(1)
        .mount(&server)
        .await;
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_fj"))
        .env("FJ_CONFIG_DIR", &config)
        .env("FJ_NO_KEYCHAIN", "1")
        .current_dir(dir.path())
        .args(["--host", &url, "work", "context", "-R", "o/r", "--json"])
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let context: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(context["host"], host);
    assert_eq!(context["api_reachable"], true);
    assert_eq!(context["default_branch"], "main");
}
