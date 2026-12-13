#[path = "support/pat_profiles.rs"]
pub mod profile_support;
#[path = "support/account_override.rs"]
pub mod support;

use profile_support::{call, server};
use wiremock::MockServer;

fn success(out: &std::process::Output) {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test]
async fn stored_url_key_uses_stored_transport_for_api() {
    let forge = MockServer::start().await;
    let other = MockServer::start().await;
    let host = format!("localhost:{}", forge.address().port());
    let key = format!("https://{host}");
    let dir = support::config(&forge, &other);
    std::fs::write(
        dir.path().join("fj/hosts.toml"),
        format!("current = '{key}'\n[hosts.'{key}']\nweb_url = 'http://{host}'\n"),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("fj/tokens.toml"),
        format!("[tokens]\n'{key}' = 'tok'\n"),
    )
    .unwrap();
    server(&forge, "tok", "operator").await;

    success(&call(dir.path(), &["api", "user"]).await);
    success(&call(dir.path(), &["--host", &key, "api", "user"]).await);
    let requests = forge.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|r| r.url.path() == "/api/v1/user"));
}

#[tokio::test]
async fn legacy_login_keeps_existing_url_and_stores_new_url() {
    let forge = MockServer::start().await;
    let other = MockServer::start().await;
    let host = format!("localhost:{}", forge.address().port());
    let stored_url = format!("https://{host}");
    let input_url = format!("http://{host}");
    server(&forge, "tok", "operator").await;

    for existing in [true, false] {
        let dir = support::config(&forge, &other);
        let file = dir.path().join("fj/hosts.toml");
        let initial = if existing {
            format!("current = '{host}'\n[hosts.'{host}']\nweb_url = '{stored_url}'\n")
        } else {
            String::new()
        };
        std::fs::write(&file, &initial).unwrap();
        let failed = call(
            dir.path(),
            &["auth", "login", "--host", &input_url, "--token", "bad"],
        )
        .await;
        assert!(!failed.status.success());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), initial);

        let out = call(
            dir.path(),
            &["auth", "login", "--host", &input_url, "--token", "tok"],
        )
        .await;
        success(&out);
        let saved: toml::Value = std::fs::read_to_string(&file).unwrap().parse().unwrap();
        let expected = if existing { &stored_url } else { &input_url };
        assert_eq!(
            saved["hosts"][host.as_str()]["web_url"].as_str(),
            Some(expected.as_str())
        );
    }
}
