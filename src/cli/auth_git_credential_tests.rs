use super::*;

fn input(host: &str, path: &str, capability: bool) -> Vec<String> {
    let mut lines = vec![
        "protocol=https".into(),
        format!("host={host}"),
        format!("path={path}"),
    ];
    if capability {
        lines.push("capability[]=authtype".into());
    }
    lines
}

#[test]
fn gateway_protocol_decisions() {
    let platform = "https://example.org:8443/mount";
    let path = "mount/api/v1/forge-gateway/one/alice/repo.git/info/refs";
    let valid = input("example.org:8443", path, true);
    assert_eq!(decide(&valid, Some("one"), platform), Decision::Answer);
    assert_eq!(
        decide(&valid, Some("two"), platform),
        Decision::Instance("one".into())
    );
    assert_eq!(
        decide(
            &input("example.org:8443", path, false),
            Some("one"),
            platform
        ),
        Decision::Upgrade
    );
    for lines in [
        input("elsewhere.org:8443", path, true),
        input("example.org", path, true),
        input(
            "example.org:8443",
            "api/v1/forge-gateway/one/alice/repo",
            true,
        ),
        input(
            "example.org:8443",
            "mount/api/v1/forge-gateway/one/alice",
            true,
        ),
        input(
            "example.org:8443",
            "mount/api/v1/forge-gateway/one/alice/.git",
            true,
        ),
        vec![
            "protocol=http".into(),
            "host=example.org:8443".into(),
            format!("path={path}"),
        ],
    ] {
        assert_eq!(decide(&lines, Some("one"), platform), Decision::Ignore);
    }
    assert_eq!(
        decide(
            &input(
                "example.org:8443",
                "mount/api/v1/forge-gateway/one/a/r",
                true
            ),
            Some("one"),
            platform
        ),
        Decision::Answer
    );
}

#[test]
fn failure_response_never_contains_credentials() {
    for decision in [
        Decision::Ignore,
        Decision::Instance("other".into()),
        Decision::Upgrade,
    ] {
        let (stdout, _) = refusal(&decision).unwrap();
        assert!(!stdout.contains("credential="));
    }
    assert_eq!(response(None), "quit=1\n");
    assert!(!response(None).contains("credential="));
    assert_eq!(
        response(Some("test")),
        "capability[]=authtype\nauthtype=Bearer\ncredential=test\nephemeral=true\n"
    );
}
