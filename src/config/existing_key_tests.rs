use super::{apply_transport, existing_key, input_key, Host, Hosts};

fn hosts(keys: &[&str]) -> Hosts {
    let mut hosts = Hosts::default();
    for key in keys {
        hosts.hosts.insert((*key).into(), Default::default());
    }
    hosts
}

#[test]
fn authority_folds_case_but_mount_paths_stay_exact() {
    let legacy = hosts(&["FORGE.EXAMPLE:3000", "Forge.Example/Forge"]);
    let find = |h: &Hosts, k| existing_key(h, k).unwrap();
    assert_eq!(
        find(&legacy, "forge.example:3000").as_deref(),
        Some("FORGE.EXAMPLE:3000")
    );
    assert_eq!(
        find(&legacy, "forge.example/Forge").as_deref(),
        Some("Forge.Example/Forge")
    );
    assert_eq!(find(&legacy, "forge.example/forge"), None);
    // Exact keys win, so case-distinct mounts stay individually reachable.
    let mounts = hosts(&["forge.example/Forge", "forge.example/forge"]);
    for key in ["forge.example/Forge", "forge.example/forge"] {
        assert_eq!(find(&mounts, key).as_deref(), Some(key));
    }
    let twins = hosts(&["FORGE.EXAMPLE", "Forge.example"]);
    assert!(existing_key(&twins, "forge.example").is_err());
}

#[test]
fn url_host_forms_find_the_stored_key() {
    let configured = hosts(&["commons.fjord.host", "forge.example/Forge"]);
    for input in [
        "commons.fjord.host",
        "https://commons.fjord.host",
        "http://commons.fjord.host",
        "https://commons.fjord.host/",
        "commons.fjord.host/",
        "http://commons.fjord.host/",
    ] {
        assert_eq!(
            input_key(&configured, input).unwrap().as_deref(),
            Some("commons.fjord.host")
        );
        assert_eq!(
            configured.resolve_host(Some(input)).unwrap(),
            "commons.fjord.host"
        );
    }
    assert_eq!(
        input_key(&configured, "http://forge.example/Forge/")
            .unwrap()
            .as_deref(),
        Some("forge.example/Forge")
    );
}

#[test]
fn stored_url_keys_are_not_rewritten() {
    let configured = hosts(&["http://127.0.0.1:3000", "https://example.org/mount"]);
    for key in ["http://127.0.0.1:3000", "https://example.org/mount"] {
        assert_eq!(
            existing_key(&configured, key).unwrap().as_deref(),
            Some(key)
        );
        assert_eq!(input_key(&configured, key).unwrap().as_deref(), Some(key));
        assert_eq!(configured.resolve_host(Some(key)).unwrap(), key);
    }
}

#[test]
fn url_key_resolves_all_host_forms_and_rejects_ambiguity() {
    let configured = hosts(&["https://Platform.Example/Mount"]);
    for input in [
        "platform.example/Mount",
        "https://platform.example/Mount/",
        "http://platform.example/Mount",
    ] {
        assert_eq!(
            input_key(&configured, input).unwrap().as_deref(),
            Some("https://Platform.Example/Mount")
        );
        assert_eq!(
            configured.resolve_host(Some(input)).unwrap(),
            "https://Platform.Example/Mount"
        );
    }
    assert_eq!(
        input_key(&configured, "platform.example/mount").unwrap(),
        None
    );
    let ambiguous = hosts(&["https://platform.example", "http://platform.example"]);
    assert!(input_key(&ambiguous, "platform.example").is_err());
}

#[test]
fn stored_key_input_carries_no_transport_even_with_whitespace() {
    let mut hosts = Hosts::default();
    hosts.hosts.insert(
        "https://forge.example".into(),
        Host {
            web_url: Some("http://forge.example".into()),
            ..Default::default()
        },
    );
    for input in ["https://forge.example", " https://forge.example\n"] {
        let mut config = hosts.hosts["https://forge.example"].clone();
        apply_transport(&hosts, &mut config, Some(input)).unwrap();
        assert_eq!(config.web_url.as_deref(), Some("http://forge.example"));
    }
    let mut config = hosts.hosts["https://forge.example"].clone();
    apply_transport(&hosts, &mut config, Some("https://other.example")).unwrap();
    assert_eq!(config.web_url.as_deref(), Some("https://other.example"));
}
