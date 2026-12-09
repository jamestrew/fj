use std::time::Duration;

use crate::client::{AuthScheme, Client};
use url::Url;

fn name_ok(s: &str) -> bool {
    !s.is_empty()
        && !matches!(s, "." | "..")
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
}

async fn choose(
    client: &Client,
    full_name: &str,
    fallback: String,
    allow_http: bool,
) -> (String, Option<String>) {
    // An explicit ssh preference keeps its URL; PAT hosts are untouched.
    if client.auth_scheme() != AuthScheme::FjordBearer || client.config().git_protocol == "ssh" {
        return (fallback, None);
    }
    let Some(account) = client.config().fjord_account.as_ref() else {
        return (fallback, None);
    };
    let Some(instance) = account
        .default_instance_id
        .as_deref()
        .filter(|s| name_ok(s))
    else {
        return (fallback, None);
    };
    let Some((owner, repo)) = full_name.split_once('/') else {
        return (fallback, None);
    };
    if !name_ok(owner) || !name_ok(repo) {
        return (fallback, None);
    }
    let platform = account.platform_url.trim_end_matches('/');
    let Ok(base) = Url::parse(platform) else {
        return (fallback, None);
    };
    if !(base.scheme() == "https"
        || (cfg!(test)
            && allow_http
            && base.scheme() == "http"
            && base.host_str() == Some("127.0.0.1")))
        || base.host().is_none()
        || !base.username().is_empty()
        || base.password().is_some()
        || base.query().is_some()
        || base.fragment().is_some()
        || base.as_str().trim_end_matches('/') != platform
    {
        return (fallback, None);
    }
    let scope = format!("{platform}/api/v1/forge-gateway");
    let prefix = format!("{scope}/{instance}/");
    let url = format!("{prefix}{owner}/{repo}.git");
    let Ok(parsed) = Url::parse(&url) else {
        return (fallback, None);
    };
    if parsed.as_str() != url || !parsed.as_str().starts_with(&prefix) {
        return (fallback, None);
    }
    let Some(token) = client.current_token() else {
        return (fallback, None);
    };
    let Ok(http) = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
    else {
        return (fallback, None);
    };
    let probe = format!("{url}/info/refs?service=git-upload-pack");
    let ok = http
        .get(probe)
        .bearer_auth(token)
        .send()
        .await
        .is_ok_and(|response| {
            response.status() == reqwest::StatusCode::OK
                && response
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| {
                        v.split(';').next().is_some_and(|v| {
                            v.trim()
                                .eq_ignore_ascii_case("application/x-git-upload-pack-advertisement")
                        })
                    })
        });
    if ok {
        (url, Some(scope))
    } else {
        (fallback, None)
    }
}

pub(crate) async fn clone(
    client: &Client,
    full_name: &str,
    fallback: String,
    dest: Option<&str>,
) -> anyhow::Result<()> {
    clone_inner(client, full_name, fallback, dest, false).await
}

pub(super) async fn clone_inner(
    client: &Client,
    full_name: &str,
    fallback: String,
    dest: Option<&str>,
    allow_http: bool,
) -> anyhow::Result<()> {
    let (url, scope) = choose(client, full_name, fallback, allow_http).await;
    super::clone(&url, dest)?;
    if let Some(scope) = scope {
        hint(&scope);
    }
    Ok(())
}

fn hint(scope: &str) {
    let key = format!("credential.{scope}.helper");
    // Only the fj helper answers for the gateway; another helper (such as `store`)
    // leaves plain git without a credential.
    let installed = super::command()
        .args(["config", "--global", "--get-all", &key])
        .output()
        .is_ok_and(|o| {
            o.status.success()
                && String::from_utf8_lossy(&o.stdout).contains("fj auth git-credential")
        });
    if !installed {
        eprintln!("Plain git in this clone needs `fj auth setup-git` and Git 2.46 or newer.");
    }
}

#[cfg(test)]
#[path = "gateway_clone_tests.rs"]
mod tests;
