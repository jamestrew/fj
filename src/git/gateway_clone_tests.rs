use super::*;
use crate::config::hosts::{FjordAccount, Host};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn client(platform: &str, scheme: AuthScheme) -> Client {
    Client::for_base_url_with_scheme(
        format!("{platform}/api/v1/").parse().unwrap(),
        Some("probe-secret".into()),
        scheme,
    )
    .unwrap()
    .with_config(Host {
        fjord_account: Some(FjordAccount {
            platform_url: platform.into(),
            default_instance_id: Some("inst".into()),
            ..Default::default()
        }),
        ..Default::default()
    })
}

#[tokio::test]
async fn probe_accepts_only_the_advertisement_and_never_follows_redirects() {
    for (status, content_type, delay, expected) in [
        (200, "application/x-git-upload-pack-advertisement", 0, true),
        (404, "text/plain", 0, false),
        (401, "text/plain", 0, false),
        (500, "text/plain", 0, false),
        (200, "text/html", 0, false),
        (302, "text/plain", 0, false),
        (200, "application/x-git-upload-pack-advertisement", 6, false),
    ] {
        let server = MockServer::start().await;
        // The body sets the content type, so it must carry the one under test.
        let body: &[u8] = if status == 404 {
            b"git-not-enabled"
        } else {
            b""
        };
        let response = ResponseTemplate::new(status)
            .insert_header("Location", "/elsewhere")
            .set_body_raw(body, content_type)
            .set_delay(Duration::from_secs(delay));
        Mock::given(method("GET"))
            .and(path("/api/v1/forge-gateway/inst/o/r.git/info/refs"))
            .and(query_param("service", "git-upload-pack"))
            .and(header("authorization", "Bearer probe-secret"))
            .respond_with(response)
            .mount(&server)
            .await;
        let c = client(&server.uri(), AuthScheme::FjordBearer);
        let result = tokio::time::timeout(
            Duration::from_secs(7),
            choose(&c, "o/r", "fallback".into(), true),
        )
        .await
        .unwrap();
        assert_eq!(
            result.0,
            if expected {
                format!("{}/api/v1/forge-gateway/inst/o/r.git", server.uri())
            } else {
                "fallback".into()
            }
        );
        let requests = tokio::time::timeout(Duration::from_secs(2), server.received_requests())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].url.path(),
            "/api/v1/forge-gateway/inst/o/r.git/info/refs"
        );
    }
}

#[tokio::test]
async fn pat_and_invalid_names_never_probe() {
    let server = MockServer::start().await;
    let base = client(&server.uri(), AuthScheme::FjordBearer);
    let config = Host {
        git_protocol: "ssh".into(),
        ..base.config().clone()
    };
    let ssh = base.with_config(config);
    assert_eq!(
        choose(&ssh, "o/r", "ssh://fallback".into(), true).await.0,
        "ssh://fallback"
    );
    for (scheme, name) in [
        (AuthScheme::Pat, "o/r"),
        (AuthScheme::FjordBearer, "bad%2fo/r"),
        (AuthScheme::FjordBearer, "o/../r"),
        (AuthScheme::FjordBearer, "o/r?x"),
        (AuthScheme::FjordBearer, "../r"),
    ] {
        let c = client(&server.uri(), scheme);
        assert_eq!(
            choose(&c, name, "fallback".into(), true).await.0,
            "fallback"
        );
    }
    assert!(
        tokio::time::timeout(Duration::from_secs(2), server.received_requests())
            .await
            .unwrap()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn unavailable_server_and_http_without_test_seam_fall_back() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let platform = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let c = client(&platform, AuthScheme::FjordBearer);
    for allow_http in [false, true] {
        let result = tokio::time::timeout(
            Duration::from_secs(7),
            choose(&c, "o/r", "fallback".into(), allow_http),
        )
        .await
        .unwrap();
        assert_eq!(result.0, "fallback");
    }
}
