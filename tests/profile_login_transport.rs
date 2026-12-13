#[path = "support/pat_profiles.rs"]
pub mod profile_support;
#[path = "support/account_override.rs"]
pub mod support;

use profile_support::{call, server};
use wiremock::MockServer;

#[tokio::test]
async fn named_login_uses_explicit_url_without_changing_stored_transport() {
    let forge = MockServer::start().await;
    let other = MockServer::start().await;
    let port = forge.address().port();
    let host = format!("localhost:{port}");
    let stored_url = format!("https://{host}");
    let input_url = format!("http://LOCALHOST:{port}/");
    server(&forge, "tok-a", "qa-a").await;

    for key in [&host, &stored_url] {
        let dir = support::config(&forge, &other);
        let file = dir.path().join("fj/hosts.toml");
        let initial = format!("current = '{key}'\n[hosts.'{key}']\nweb_url = '{stored_url}'\n");
        std::fs::write(&file, &initial).unwrap();

        let bare = call(
            dir.path(),
            &[
                "auth",
                "login",
                "--host",
                &host,
                "--account",
                "qa-a",
                "--token",
                "tok-a",
            ],
        )
        .await;
        assert!(!bare.status.success());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), initial);

        let explicit = call(
            dir.path(),
            &[
                "auth",
                "login",
                "--host",
                &input_url,
                "--account",
                "qa-a",
                "--token",
                "tok-a",
            ],
        )
        .await;
        assert!(
            explicit.status.success(),
            "{}",
            String::from_utf8_lossy(&explicit.stderr)
        );
        let saved: toml::Value = std::fs::read_to_string(&file).unwrap().parse().unwrap();
        let hosts = saved["hosts"].as_table().unwrap();
        assert_eq!(hosts.len(), 1);
        assert_eq!(
            hosts[key.as_str()]["web_url"].as_str(),
            Some(stored_url.as_str())
        );

        let switch = |host: &str| {
            let args = ["--account", "qa-a", "auth", "switch", host]
                .map(String::from)
                .to_vec();
            let dir = dir.path().to_path_buf();
            async move {
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                call(&dir, &args).await
            }
        };
        assert!(!switch(&host).await.status.success());
        let switched = switch(&input_url).await;
        assert!(
            switched.status.success(),
            "{}",
            String::from_utf8_lossy(&switched.stderr)
        );
        let saved: toml::Value = std::fs::read_to_string(&file).unwrap().parse().unwrap();
        assert_eq!(saved["hosts"].as_table().unwrap().len(), 1);
        assert_eq!(
            saved["hosts"][key.as_str()]["web_url"].as_str(),
            Some(stored_url.as_str())
        );
    }
}

#[tokio::test]
async fn implicit_current_host_keeps_its_stored_transport() {
    let forge = MockServer::start().await;
    let other = MockServer::start().await;
    let host = format!("localhost:{}", forge.address().port());
    let key = format!("https://{host}");
    server(&forge, "tok-a", "qa-a").await;
    let dir = support::config(&forge, &other);
    std::fs::write(
        dir.path().join("fj/hosts.toml"),
        format!("current = '{key}'\n[hosts.'{key}']\nweb_url = 'http://{host}'\n"),
    )
    .unwrap();
    let out = call(
        dir.path(),
        &["--account", "qa-a", "auth", "login", "--token", "tok-a"],
    )
    .await;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
