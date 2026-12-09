use super::*;
use std::process::Command;

#[test]
fn rejects_unsafe_platform_urls() {
    for url in [
        "http://example.org",
        "https://u@example.org",
        "https://example.org/?x=y",
        "https://example.org/#x",
        "https://example.org/a b",
        "https://example.org/$(id)",
        "https://example.org/'x'",
        "https://example.org/../other",
    ] {
        assert!(scope(url).is_err(), "{url}");
    }
    assert_eq!(
        scope("https://example.org:8443/mount/").unwrap(),
        "https://example.org:8443/mount/api/v1/forge-gateway"
    );
}

#[test]
fn setup_is_idempotent_in_global_config() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    // Use a child process to isolate the global config environment from other tests.
    let exe = std::env::current_exe().unwrap();
    let output = Command::new(exe)
        .args([
            "--exact",
            "cli::auth_gateway_setup::tests::setup_child",
            "--ignored",
        ])
        .env("GIT_CONFIG_GLOBAL", &config)
        .env("FJ_CONFIG_DIR", dir.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let get = |key: &str| {
        Command::new("git")
            .args(["config", "--global", "--get-all", key])
            .env("GIT_CONFIG_GLOBAL", &config)
            .output()
            .unwrap()
    };
    let scope = "credential.https://example.org/mount/api/v1/forge-gateway";
    let helpers = get(&format!("{scope}.helper"));
    assert!(helpers.status.success());
    assert_eq!(
        String::from_utf8(helpers.stdout).unwrap(),
        "\n!fj auth git-credential --host https://example.org/mount\n"
    );
    assert_eq!(
        String::from_utf8(get(&format!("{scope}.useHttpPath")).stdout).unwrap(),
        "true\n"
    );
    let redirects = "http.https://example.org/mount/api/v1/forge-gateway.followRedirects";
    assert_eq!(String::from_utf8(get(redirects).stdout).unwrap(), "false\n");
    // The profile refusal names the entry setup wrote, so removing it works.
    let refusal = profiled_refusal(Some("https://example.org/mount"), None);
    assert!(
        refusal.contains(&format!("--unset-all {scope}.helper ")),
        "{refusal}"
    );
    assert!(profiled_refusal(None, Some("git.example"))
        .contains("credential.https://git.example.helper"));
    assert!(profiled_refusal(None, None).contains("credential.https://HOST.helper"));
}

#[test]
#[ignore]
fn setup_child() {
    // The key `fj auth login --fjord` stores is the platform URL.
    let key = "https://example.org/mount";
    let hosts = format!(
        "[hosts.\"{key}\"]\nauth_kind = \"fjord_account\"\n\
         [hosts.\"{key}\".fjord_account]\nplatform_url = \"{key}\"\n"
    );
    let dir = std::env::var_os("FJ_CONFIG_DIR").unwrap();
    std::fs::write(std::path::Path::new(&dir).join("hosts.toml"), hosts).unwrap();
    for _ in 0..2 {
        let args = crate::cli::auth::SetupGitArgs {
            host: Some(key.into()),
            dry_run: false,
        };
        crate::cli::auth_setup_git::setup_git(args).unwrap();
    }
}

#[test]
fn rejects_unsafe_host_keys() {
    for key in ["-x", "a b", "https://example.org/$(id)", "x;id"] {
        assert!(validate_key(key).is_err(), "{key}");
    }
    assert!(validate_key("https://fjord.sh").is_ok());
}

#[test]
#[cfg(unix)]
fn helper_runs_through_git_shell() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let stub = dir.path().join("fj");
    std::fs::write(&stub, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        dir.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    for op in ["get", "store", "erase"] {
        let command = helper("account.example");
        let output = Command::new("sh")
            .args(["-c", &format!("{} \"$@\"", &command[1..]), "sh", op])
            .env("PATH", &path)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("auth\ngit-credential\n--host\naccount.example\n{op}\n")
        );
    }
}
