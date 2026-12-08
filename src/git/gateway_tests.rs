use super::*;

fn gateway() -> Gateway {
    Gateway {
        platform: "https://platform.example/mount".into(),
        instance: Ok(Some("one".into())),
        host: "account.example".into(),
    }
}

#[test]
fn parses_only_the_configured_gateway_and_instance() {
    let gateways = [gateway()];
    for suffix in ["repo", "repo.git"] {
        let url = Url::parse(&format!(
            "https://platform.example/mount/api/v1/forge-gateway/one/owner/{suffix}"
        ))
        .unwrap();
        let remote = parse(&url, &gateways).unwrap().unwrap();
        assert_eq!(
            (
                remote.host.as_str(),
                remote.owner.as_str(),
                remote.name.as_str()
            ),
            ("account.example", "owner", "repo")
        );
    }
    let wrong =
        Url::parse("https://platform.example/mount/api/v1/forge-gateway/two/owner/repo").unwrap();
    assert!(parse(&wrong, &gateways)
        .unwrap()
        .unwrap_err()
        .to_string()
        .contains("fj instances use two"));
    for path in [
        "one/owner",
        "one/owner/repo/extra",
        "one//repo",
        "one/owner/",
    ] {
        let url = Url::parse(&format!(
            "https://platform.example/mount/api/v1/forge-gateway/{path}"
        ))
        .unwrap();
        assert!(parse(&url, &gateways).unwrap().is_err());
    }
    for host in ["other.example", "platform.example.evil"] {
        let url = Url::parse(&format!(
            "https://{host}/mount/api/v1/forge-gateway/one/owner/repo"
        ))
        .unwrap();
        assert!(parse(&url, &gateways).is_none());
        assert!(
            super::super::remote::parse_remote_with(url.as_str(), &Default::default()).is_err()
        );
    }
}

fn credential(prefix: &str) -> Credential {
    Credential {
        prefix: prefix.into(),
        token: Arc::new(RwLock::new(Some("secret-token".into()))),
    }
}

#[test]
fn appends_config_only_for_network_commands_and_valid_counts() {
    let c = credential("https://platform.example/api/v1/forge-gateway/one/");
    let mut cmd = Command::new("git");
    apply(&mut cmd, &["fetch"], Some(&c), Some("2"));
    let env: std::collections::HashMap<_, _> = cmd
        .get_envs()
        .map(|(k, v)| {
            (
                k.to_str().unwrap().to_string(),
                v.unwrap().to_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(env["GIT_CONFIG_COUNT"], "4");
    assert_eq!(
        env["GIT_CONFIG_KEY_2"],
        format!("http.{}.extraHeader", c.prefix)
    );
    assert_eq!(
        env["GIT_CONFIG_VALUE_2"],
        "Authorization: Bearer secret-token"
    );
    assert_eq!(env["GIT_CONFIG_VALUE_3"], "false");
    for (args, cred, count) in [
        (&["status"][..], Some(&c), Some("0")),
        (&["fetch"][..], None, Some("0")),
        (&["fetch"][..], Some(&c), Some("invalid")),
    ] {
        let mut cmd = Command::new("git");
        apply(&mut cmd, args, cred, count);
        assert_eq!(cmd.get_envs().count(), 0);
    }
    *c.token.write().unwrap() = Some("refreshed".into());
    let mut cmd = Command::new("git");
    apply(&mut cmd, &["push"], Some(&c), None);
    assert!(
        cmd.get_envs()
            .any(|(k, v)| k == "GIT_CONFIG_VALUE_0"
                && v.unwrap() == "Authorization: Bearer refreshed")
    );
}

#[test]
fn http_prefix_is_not_recorded() {
    record(
        "http://platform.example",
        "one",
        Arc::new(RwLock::new(Some("secret".into()))),
    );
    let guard = CREDENTIAL.read().unwrap();
    assert!(guard
        .as_ref()
        .is_none_or(|c| !c.prefix.starts_with("http:")));
}

#[test]
fn gateway_error_hint_covers_auth_and_disabled_gateway() {
    for error in ["Authentication failed", "HTTP 404"] {
        let hint = hint(Some(error));
        assert!(hint.contains("fj auth login --fjord"));
        assert!(hint.contains("not enabled by the operator"));
    }
    assert!(hint(Some("connection timed out")).is_empty());
}
