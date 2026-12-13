//! Resolve profile metadata without reading credentials or requiring an instance.
use super::{
    hosts::{AuthKind, Host, Hosts},
    profiles,
};
use anyhow::{anyhow, Context, Result};

/// Split a command-line host into its stored key and an optional explicit URL.
/// A bare host uses the stored web URL, while a supplied scheme selects the
/// request transport for this invocation.
pub fn host_input(raw: &str) -> Result<(String, Option<String>)> {
    let raw = raw.trim().trim_end_matches('/');
    if !raw.contains("://") {
        return Ok((raw.to_string(), None));
    }
    let url = url::Url::parse(raw).with_context(|| format!("invalid host URL '{raw}'"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(anyhow!("host URL must use http or https"));
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(anyhow!(
            "host URL must not contain credentials, query, or fragment"
        ));
    }
    let mut key = crate::git::remote::authority(url.as_str())
        .ok_or_else(|| anyhow!("host URL has no host"))?;
    key.push_str(url.path().trim_end_matches('/'));
    Ok((key, Some(url.as_str().trim_end_matches('/').to_string())))
}
pub fn apply(hosts: &Hosts, name: &str, config: &mut Host, account: Option<&str>) -> Result<()> {
    let canonical = account.map(profiles::canonical).transpose()?;
    let profile = profiles::selection(hosts, name, canonical.as_deref())?;
    if profile
        .as_ref()
        .is_some_and(|p| p.fjord.is_some() != (config.auth_kind == AuthKind::FjordAccount))
    {
        return Err(anyhow!("profile auth kind mismatch"));
    }
    config.selected_account = canonical
        .or_else(|| profile.as_ref().map(|p| p.user.clone()))
        .map(|u| u.parse().unwrap());
    if config.auth_kind == AuthKind::FjordAccount && config.selected_account.is_some() {
        let metadata = profile
            .as_ref()
            .and_then(|p| p.fjord.clone())
            .ok_or_else(|| anyhow!("requested Fjord profile is unavailable"))?;
        if config.fjord_account.as_ref().map(|f| &f.platform_url) != Some(&metadata.platform_url) {
            return Err(anyhow!("profile platform mismatch"));
        }
        config.fjord_account = Some(metadata);
    }
    if config.selected_account.is_some() {
        config.user = Some("[redacted account]".into());
    }
    config.selected_profile = profile;
    Ok(())
}
pub fn resolve(hosts: &Hosts, name: &str) -> Result<Host> {
    let mut config = hosts.hosts.get(name).cloned().unwrap_or_default();
    let account = crate::client::account::selected();
    apply(
        hosts,
        name,
        &mut config,
        account.as_ref().map(|a| a.as_str()),
    )?;
    Ok(config)
}
pub fn mute_scope(name: &str, config: Option<&Host>, legacy: String) -> Result<String> {
    let Some(config) = config.filter(|h| h.selected_account.is_some()) else {
        return Ok(legacy);
    };
    let identity = serde_json::to_vec(&(
        name,
        config.selected_account.as_ref().unwrap().as_str(),
        config
            .fjord_account
            .as_ref()
            .and_then(|f| f.default_instance_id.as_deref()),
    ))?;
    let digest = ring::digest::digest(&ring::digest::SHA256, &identity);
    Ok(format!(
        "profile:{}",
        digest
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    ))
}

/// The stored host key for `key`. An exact key wins. Otherwise only the
/// authority folds case (older releases stored mixed-case hosts); a mount path
/// is case-sensitive. Several folded matches are ambiguous and refused.
pub fn existing_key(hosts: &Hosts, key: &str) -> Result<Option<String>> {
    if hosts.hosts.contains_key(key) {
        return Ok(Some(key.to_string()));
    }
    let fold = |k: &str| match k.split_once('/') {
        Some((authority, path)) => format!("{}/{path}", authority.to_ascii_lowercase()),
        None => k.to_ascii_lowercase(),
    };
    let wanted = fold(key);
    let mut found = hosts.hosts.keys().filter(|k| fold(k) == wanted);
    match (found.next(), found.next()) {
        (Some(_), Some(_)) => Err(anyhow!("host '{key}' is configured under several casings")),
        (name, _) => Ok(name.cloned()),
    }
}

/// Resolve a command-line host while preserving full URL keys already on disk.
pub fn input_key(hosts: &Hosts, input: &str) -> Result<Option<String>> {
    if let Some(key) = existing_key(hosts, input)? {
        return Ok(Some(key));
    }
    let (normalized, _) = host_input(input)?;
    if let Some(key) = existing_key(hosts, &normalized)? {
        return Ok(Some(key));
    }
    let fold = |k: &str| match k.split_once('/') {
        Some((authority, path)) => format!("{}/{path}", authority.to_ascii_lowercase()),
        None => k.to_ascii_lowercase(),
    };
    let wanted = fold(&normalized);
    let mut matches = hosts
        .hosts
        .keys()
        .filter(|key| host_input(key).is_ok_and(|(stored, _)| fold(&stored) == wanted));
    match (matches.next(), matches.next()) {
        (Some(_), Some(_)) => Err(anyhow!("host '{input}' is configured under several forms")),
        (key, _) => Ok(key.cloned()),
    }
}

/// Apply an invocation's explicit URL to a temporary PAT configuration. An input
/// that is exactly a stored host key names that entry and carries no transport.
pub fn apply_transport(hosts: &Hosts, config: &mut Host, input: Option<&str>) -> Result<()> {
    let input = input.filter(|i| !hosts.hosts.contains_key(i.trim()));
    if config.auth_kind == AuthKind::Pat {
        if let Some(url) = input.map(host_input).transpose()?.and_then(|(_, url)| url) {
            config.web_url = Some(url);
        }
    }
    Ok(())
}

/// Resolve an inferred clone host using only the selected account's destination.
pub fn route(hosts: &Hosts, candidate: &str, account: Option<&str>) -> Result<(String, Host)> {
    let canonical = account.map(profiles::canonical).transpose()?;
    let account = canonical.as_deref();
    let selected = |name: &str, mut config: Host| -> Result<(String, Host)> {
        apply(hosts, name, &mut config, account)?;
        Ok((name.into(), config))
    };
    if let Some(config) = hosts.hosts.get(candidate) {
        return selected(candidate, config.clone());
    }
    let normalized = crate::git::remote::authority(candidate)
        .ok_or_else(|| anyhow!("invalid remote authority"))?;
    let candidate = normalized.as_str();
    if let Some(config) = hosts.hosts.get(candidate) {
        return selected(candidate, config.clone());
    }
    if let Some(name) = existing_key(hosts, candidate)? {
        return selected(&name, hosts.hosts[&name].clone());
    }
    let public_matches = |metadata: Option<&super::hosts::FjordAccount>| {
        metadata
            .and_then(|f| f.default_instance_public_url.as_deref())
            .and_then(crate::git::remote::authority)
            .is_some_and(|h| h.eq_ignore_ascii_case(candidate))
    };
    let mut matches = Vec::new();
    let mut known = false;
    for (name, host) in hosts
        .hosts
        .iter()
        .filter(|(_, h)| h.auth_kind == AuthKind::FjordAccount)
    {
        known |= public_matches(host.fjord_account.as_ref())
            || hosts.accounts.get(name).is_some_and(|set| {
                set.profiles
                    .values()
                    .any(|p| public_matches(p.fjord.as_ref()))
            });
        let Ok(profile) = profiles::selection(hosts, name, account) else {
            continue;
        };
        let destination = match profile.as_ref() {
            Some(profile) => profile.fjord.as_ref(),
            None if account.is_none() => host.fjord_account.as_ref(),
            None => None,
        };
        if public_matches(destination) {
            matches.push((name, host));
        }
    }
    match matches.as_slice() {
        [(name, host)] => selected(name, (*host).clone()),
        [] if !known => selected(candidate, Host::default()),
        [] => Err(anyhow!(
            "remote does not match the selected account instance; use --host/-R or switch account"
        )),
        _ => Err(anyhow!(
            "multiple eligible gateways match this remote; select --host"
        )),
    }
}
pub fn route_selected(hosts: &Hosts, candidate: &str) -> Result<String> {
    let account = crate::client::account::selected();
    route(hosts, candidate, account.as_ref().map(|a| a.as_str())).map(|(name, _)| name)
}

#[cfg(test)]
#[path = "metadata_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "existing_key_tests.rs"]
mod existing_key_tests;
