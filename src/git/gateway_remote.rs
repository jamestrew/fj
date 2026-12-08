//! Recognises a gateway remote URL for a configured Fjord Account.
use anyhow::{anyhow, Result};
use url::Url;

use crate::config::hosts::{AuthKind, Hosts};
use crate::git::remote::RemoteRepo;

/// A gateway remote the selected account cannot use: another instance, or a
/// profile that does not resolve. Discovery reports it instead of skipping.
#[derive(Debug)]
pub(in crate::git) struct Refused(String);
impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Refused {}

#[derive(Debug, Clone)]
pub(in crate::git) struct Gateway {
    pub platform: String,
    /// The selected instance, or why the selected profile did not resolve.
    pub instance: Result<Option<String>, String>,
    pub host: String,
}

impl Gateway {
    /// One per Fjord Account host, resolved the way the client resolves it.
    pub(in crate::git) fn configured(hosts: &Hosts) -> Vec<Self> {
        let accounts = hosts.hosts.iter();
        accounts
            .filter(|(_, host)| host.auth_kind == AuthKind::FjordAccount)
            .filter_map(|(name, host)| {
                let platform = host.fjord_account.as_ref()?.platform_url.clone();
                let instance = crate::config::metadata::resolve(hosts, name)
                    .map(|c| c.fjord_account.and_then(|f| f.default_instance_id))
                    .map_err(|e| e.to_string());
                Some(Self {
                    platform,
                    instance,
                    host: name.clone(),
                })
            })
            .collect()
    }
}

pub(in crate::git) fn parse(url: &Url, gateways: &[Gateway]) -> Option<Result<RemoteRepo>> {
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let mut refused = None;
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
        match &gateway.instance {
            Ok(selected) if selected.as_deref() == Some(instance) => {}
            Ok(_) => {
                refused = Some(format!(
                    "select this instance with `fj instances use {instance}`"
                ));
                continue;
            }
            Err(why) => {
                refused = Some(why.clone());
                continue;
            }
        }
        return Some(Ok(RemoteRepo {
            host: gateway.host.clone(),
            owner: owner.into(),
            name: repo.strip_suffix(".git").unwrap_or(repo).into(),
        }));
    }
    refused.map(|why| Err(Refused(why).into()))
}
