use std::path::Path;
use std::process::Command;
use std::sync::{Arc, RwLock};

use url::Url;

#[path = "gateway_remote.rs"]
mod remote_url;
pub(super) use remote_url::{parse, Gateway, InstanceMismatch};

/// The platform Bearer for this command's gateway instance (fj#222).
///
/// It reaches git only through `GIT_CONFIG_*` environment variables, never argv
/// or a file, under a key scoped to `prefix`, so git sends it to that instance's
/// paths and nowhere else. A hook run by a gateway-bound command inherits it.
#[derive(Clone)]
struct Credential {
    prefix: String,
    token: Arc<RwLock<Option<String>>>,
}
static CREDENTIAL: RwLock<Option<Credential>> = RwLock::new(None);

pub(crate) fn record(platform: &str, instance: &str, token: Arc<RwLock<Option<String>>>) {
    if instance.is_empty()
        || matches!(instance, "." | "..")
        || instance.chars().any(|c| matches!(c, '/' | '?' | '#' | '%'))
    {
        return;
    }
    let prefix = format!(
        "{}/api/v1/forge-gateway/{instance}/",
        platform.trim_end_matches('/')
    );
    if Url::parse(&prefix).is_ok_and(|u| {
        u.scheme() == "https"
            && u.host().is_some()
            && u.username().is_empty()
            && u.password().is_none()
            && u.query().is_none()
            && u.fragment().is_none()
    }) {
        if let Ok(mut current) = CREDENTIAL.write() {
            *current = Some(Credential { prefix, token });
        }
    }
}

fn apply(cmd: &mut Command, args: &[&str], credential: Option<&Credential>, count: Option<&str>) {
    if !super::is_network_op(args) {
        return;
    }
    let Some(credential) = credential else { return };
    let Some(count) = count.map_or(Some(0usize), |v| v.parse::<usize>().ok()) else {
        return;
    };
    let Some(next) = count.checked_add(2) else {
        return;
    };
    let Ok(token) = credential.token.read() else {
        return;
    };
    let Some(token) = token.as_ref() else { return };
    cmd.env("GIT_CONFIG_COUNT", next.to_string())
        .env(
            format!("GIT_CONFIG_KEY_{count}"),
            format!("http.{}.extraHeader", credential.prefix),
        )
        .env(
            format!("GIT_CONFIG_VALUE_{count}"),
            format!("Authorization: Bearer {token}"),
        )
        .env(
            format!("GIT_CONFIG_KEY_{}", count + 1),
            format!("http.{}.followRedirects", credential.prefix),
        )
        .env(format!("GIT_CONFIG_VALUE_{}", count + 1), "false");
}

/// Whether this network command talks to `prefix`: a URL under it, or a named
/// remote (the first operand) whose every URL is under it. Hooks inherit git's
/// environment, so a command bound elsewhere must not be given the token.
fn targets(dir: Option<&Path>, args: &[&str], prefix: &str) -> bool {
    let mut operands = args.iter().skip(1).filter(|a| !a.starts_with('-'));
    let Some(destination) = operands.next() else {
        return false;
    };
    if destination.starts_with(prefix) {
        return true;
    }
    let mut cmd = super::command();
    if let Some(dir) = dir {
        cmd.arg("-C").arg(dir);
    }
    cmd.args(["remote", "get-url", "--all"]);
    if args.first() == Some(&"push") {
        cmd.arg("--push");
    }
    cmd.args(["--", destination]).output().is_ok_and(|out| {
        let urls = String::from_utf8_lossy(&out.stdout);
        out.status.success()
            && !urls.trim().is_empty()
            && urls.lines().all(|url| url.starts_with(prefix))
    })
}

fn recorded() -> Option<Credential> {
    CREDENTIAL.read().ok()?.clone()
}

pub(super) fn configure(cmd: &mut Command, dir: Option<&Path>, args: &[&str]) {
    let count = std::env::var("GIT_CONFIG_COUNT");
    if matches!(count, Err(std::env::VarError::NotUnicode(_))) || !super::is_network_op(args) {
        return;
    }
    let credential = recorded().filter(|c| targets(dir, args, &c.prefix));
    apply(cmd, args, credential.as_ref(), count.as_deref().ok());
}

/// A push that runs before any API call would carry an expired token. One
/// authenticated read first lets the client refresh it; the push reports any
/// failure itself.
pub(crate) async fn freshen(client: &crate::client::Client, remote: &str) {
    if recorded().is_some_and(|c| targets(None, &["push", remote], &c.prefix)) {
        let _ = crate::api::user::current(client).await;
    }
}

pub(super) fn hint(stderr: Option<&str>) -> String {
    if stderr.is_none_or(|s| {
        super::is_credential_failure(s) || s.contains("404") || s.contains("not found")
    }) {
        "\nIf the session expired, sign in again with `fj auth login --fjord`. If the error is 404, git over the gateway is not enabled by the operator.".into()
    } else {
        String::new()
    }
}

pub(super) fn is_gateway(args: &[&str]) -> bool {
    recorded().is_some_and(|c| targets(None, args, &c.prefix))
}

#[cfg(test)]
#[path = "gateway_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "gateway_http_tests.rs"]
mod http_tests;
