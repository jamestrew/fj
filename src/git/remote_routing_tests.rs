use super::*;

#[test]
fn gateway_remote_routes_to_its_account_key() {
    let hosts: crate::config::hosts::Hosts = toml::from_str(
        r#"
[hosts."account.example"]
auth_kind = "fjord_account"
[hosts."account.example".fjord_account]
platform_url = "https://platform.example/mount"
default_instance_id = "one"
default_instance_public_url = "https://forge.example"
"#,
    )
    .unwrap();
    let mut known = KnownForges::default();
    known.gateways.push(super::super::gateway::Gateway {
        platform: "https://platform.example/mount".into(),
        instance: Ok(Some("one".into())),
        host: "account.example".into(),
    });
    let remote = parse_remote_with(
        "https://platform.example/mount/api/v1/forge-gateway/one/o/r.git",
        &known,
    )
    .unwrap();
    let (key, _) = crate::config::metadata::route(&hosts, &remote.host, None).unwrap();
    assert_eq!(key, "account.example");
}

#[test]
fn another_instance_is_skipped_only_when_a_host_is_named() {
    const NAME: &str =
        "git::remote::routing_tests::another_instance_is_skipped_only_when_a_host_is_named";
    if std::env::var_os("FJ_ROUTING_CHILD").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME])
            .env("FJ_ROUTING_CHILD", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("hosts.toml"),
        "[hosts.\"account.example\"]\nauth_kind = \"fjord_account\"\n\
         [hosts.\"account.example\".fjord_account]\n\
         platform_url = \"https://platform.example\"\ndefault_instance_id = \"two\"\n",
    )
    .unwrap();
    std::env::set_var("FJ_CONFIG_DIR", dir.path());
    std::env::set_var("FJ_NO_KEYCHAIN", "1");
    std::env::set_current_dir(dir.path()).unwrap();
    let base = "https://platform.example/api/v1/forge-gateway";
    for args in [
        vec!["init", "-q"],
        vec!["remote", "add", "upstream", &format!("{base}/one/o/r.git")],
        vec!["remote", "add", "origin", &format!("{base}/two/me/r.git")],
    ] {
        assert!(crate::git::command()
            .args(&args)
            .status()
            .unwrap()
            .success());
    }
    let error = discover_optional(None, false).unwrap_err().to_string();
    assert!(error.contains("fj instances use one"), "{error}");
    // `-R` names the repository, so the clone's remotes cannot fail the command.
    assert!(discover_optional(None, true).unwrap().is_none());
    assert!(crate::cli::work::current_identity(true, None).is_ok());
    assert!(crate::cli::work::current_identity(false, None).is_err());
    let found = discover(Some("account.example")).unwrap();
    assert_eq!(found.slug(), "me/r");
}

#[test]
fn gateway_discovery_follows_the_selected_profile() {
    const NAME: &str = "git::remote::routing_tests::gateway_discovery_follows_the_selected_profile";
    if std::env::var_os("FJ_ROUTING_CHILD").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME])
            .env("FJ_ROUTING_CHILD", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // The host-level default is "one"; the selected profile targets "two".
    let config = |default_account: &str| {
        format!(
            r#"
[hosts."account.example"]
auth_kind = "fjord_account"
[hosts."account.example".fjord_account]
platform_url = "https://platform.example"
default_instance_id = "one"
[accounts."account.example"]
default_account = "{default_account}"
[accounts."account.example".profiles.me]
user = "me"
generation = "g"
[accounts."account.example".profiles.me.fjord]
platform_url = "https://platform.example"
default_instance_id = "two"
"#
        )
    };
    let hosts = dir.path().join("hosts.toml");
    std::fs::write(&hosts, config("me")).unwrap();
    std::env::set_var("FJ_CONFIG_DIR", dir.path());
    std::env::set_var("FJ_NO_KEYCHAIN", "1");
    std::env::set_current_dir(dir.path()).unwrap();
    let git = |args: &[&str]| {
        let status = crate::git::command().args(args).status().unwrap();
        assert!(status.success());
    };
    let url =
        |instance| format!("https://platform.example/api/v1/forge-gateway/{instance}/o/r.git");
    let refusal = |host| {
        let resolved = crate::cli::context::resolve_repo(None, host);
        format!("{:#}", resolved.err().expect("refused"))
    };
    let account = Some("account.example");
    git(&["init", "-q"]);
    git(&["remote", "add", "origin", &url("two")]);
    assert_eq!(discover(None).unwrap().slug(), "o/r");

    git(&["remote", "set-url", "origin", &url("one")]);
    // One mismatching remote stops every lookup, pinned or not.
    for pinned in [false, true] {
        if pinned {
            git(&["config", "fj.resolved", "o/r"]);
        }
        for host in [None, account] {
            let error = refusal(host);
            assert!(error.contains("fj instances use one"), "{pinned} {error}");
        }
    }
    // A direct `--host` is the destination, so the gateway remote is moot.
    let direct = crate::git::pinned::pinned_remote(Some("forge.example"), true);
    assert!(direct.unwrap().is_none());

    std::fs::write(&hosts, config("gone")).unwrap();
    let missing = "default account profile is missing";
    for host in [None, account] {
        let error = refusal(host);
        assert!(error.contains(missing), "{error}");
    }
    assert!(discover_optional(None, false).is_err());
    assert!(discover_optional(None, true).unwrap().is_none());
}
