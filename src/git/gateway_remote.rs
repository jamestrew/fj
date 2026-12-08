//! Recognises a gateway remote URL for a configured Fjord Account.
use anyhow::{anyhow, Result};
use url::Url;

use crate::git::remote::RemoteRepo;

#[derive(Debug)]
pub(in crate::git) struct InstanceMismatch(String);
impl std::fmt::Display for InstanceMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "select this instance with `fj instances use {}`", self.0)
    }
}
impl std::error::Error for InstanceMismatch {}

#[derive(Debug, Clone)]
pub(in crate::git) struct Gateway {
    pub platform: String,
    pub instance: Option<String>,
    pub host: String,
}

pub(in crate::git) fn parse(url: &Url, gateways: &[Gateway]) -> Option<Result<RemoteRepo>> {
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let mut mismatch = None;
    for gateway in gateways {
        let Ok(base) = Url::parse(&gateway.platform) else {
            continue;
        };
        if base.scheme() != url.scheme()
            || base.host() != url.host()
            || base.port_or_known_default() != url.port_or_known_default()
        {
            continue;
        }
        let prefix = format!(
            "{}/api/v1/forge-gateway/",
            base.path().trim_end_matches('/')
        );
        let Some(path) = url.path().strip_prefix(&prefix) else {
            continue;
        };
        let mut parts = path.split('/');
        let (Some(instance), Some(owner), Some(repo), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Some(Err(anyhow!("invalid gateway remote path")));
        };
        if instance.is_empty() || owner.is_empty() || repo.is_empty() || repo == ".git" {
            return Some(Err(anyhow!("invalid gateway remote path")));
        }
        if gateway.instance.as_deref() != Some(instance) {
            mismatch = Some(instance.to_string());
            continue;
        }
        return Some(Ok(RemoteRepo {
            host: gateway.host.clone(),
            owner: owner.into(),
            name: repo.strip_suffix(".git").unwrap_or(repo).into(),
        }));
    }
    mismatch.map(|id| Err(InstanceMismatch(id).into()))
}
