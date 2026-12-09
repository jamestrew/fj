use anyhow::{anyhow, Context, Result};
use url::Url;

pub(super) fn scope(platform: &str) -> Result<String> {
    if !platform
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '/' | '.' | '-' | '_' | '~'))
    {
        return Err(anyhow!("invalid platform URL"));
    }
    let url = Url::parse(platform).context("invalid platform URL")?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.as_str().trim_end_matches('/') != platform.trim_end_matches('/')
    {
        return Err(anyhow!("invalid platform URL"));
    }
    Ok(format!(
        "{}/api/v1/forge-gateway",
        platform.trim_end_matches('/')
    ))
}

/// A Fjord Account is keyed by its platform URL (or a bare host). Either form
/// must be safe to interpolate into the shell helper string.
fn validate_key(host: &str) -> Result<()> {
    super::auth_setup_git::validate_hostname(host).or_else(|_| scope(host).map(drop))
}

fn helper(host: &str) -> String {
    format!("!fj auth git-credential --host {host}")
}

/// Why a profiled host cannot use the helper, naming the entry to remove.
/// A Fjord Account's helper is scoped to the gateway path, not the host.
pub(super) fn profiled_refusal(platform: Option<&str>, host: Option<&str>) -> String {
    let url = match (platform, host) {
        (Some(p), _) => scope(p).unwrap_or_else(|_| "https://HOST".into()),
        (None, Some(h)) => format!("https://{h}"),
        (None, None) => "https://HOST".into(),
    };
    format!("profiled hosts cannot use the fj git helper; remove it with git config --global --unset-all credential.{url}.helper and configure a standard Git credential helper")
}

pub(super) fn install(host: &str, platform: &str, dry_run: bool) -> Result<()> {
    validate_key(host)?;
    let scope = scope(platform)?;
    let key = format!("credential.{scope}.helper");
    let path_key = format!("credential.{scope}.useHttpPath");
    let value = helper(host);
    // Same restriction as fj's own git: a redirect must not carry the bearer off the gateway.
    let redirect_key = format!("http.{scope}.followRedirects");
    // The restrictions go in before the helper, so an interrupted setup never leaves
    // a bearer helper active without them.
    let commands: Vec<Vec<&str>> = vec![
        vec!["--replace-all", &redirect_key, "false"],
        vec!["--replace-all", &path_key, "true"],
        vec!["--replace-all", &key, ""],
        vec!["--add", &key, &value],
    ];
    for args in commands {
        if dry_run {
            println!(
                "git config --global {} {:?} {:?}",
                args[0], args[1], args[2]
            );
        } else {
            let _foreground = crate::interrupt::ForegroundChild::enter();
            let status = std::process::Command::new("git")
                .args(["config", "--global"])
                .args(&args)
                .status()
                .context("running git config")?;
            if !status.success() {
                return Err(anyhow!("git config failed with status {status}"));
            }
        }
    }
    if !dry_run {
        println!("✓ Installed git credential helper for {host}");
    }
    Ok(())
}

#[cfg(test)]
#[path = "auth_gateway_setup_tests.rs"]
mod tests;
