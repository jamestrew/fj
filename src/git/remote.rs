//! Detect the Forgejo repo associated with the current working directory by
//! reading git remotes. Used so `fj pr list` (etc.) work without `-R` inside
//! a clone.

#[path = "authority.rs"]
mod authority;
use anyhow::{anyhow, Context, Result};
pub use authority::authority;

/// A parsed `owner/name` plus its normalized host/port authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRepo {
    pub host: String,
    pub owner: String,
    pub name: String,
}

impl RemoteRepo {
    #[allow(dead_code)]
    pub fn slug(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}

/// Forges with an established relationship to an `ssh.<forge>` git endpoint, as
/// normalized authorities: the Fjord instance URLs held in `hosts.toml`. Only
/// these let an `ssh.<forge>` remote resolve to `<forge>`; a host key, a PAT
/// web URL or an explicit `--host` says that a forge exists, not that
/// `ssh.<forge>` is its git endpoint, so any other `ssh.<name>` keeps the
/// identity it names.
#[derive(Debug, Default, Clone)]
pub struct KnownForges {
    /// Fjord instance authorities: the only evidence for stripping `ssh.`.
    instances: Vec<String>,
    /// Every configured host key. A host configured as `ssh.<name>` is a forge
    /// in its own right and keeps its name.
    configured: Vec<String>,
    /// Host keys that authenticate with a personal access token. A PAT entry
    /// for the parent is one `route()` prefers over the Fjord gateway.
    pat: Vec<String>,
    gateways: Vec<super::gateway::Gateway>,
}

impl KnownForges {
    #[cfg(test)]
    pub fn new<I, S>(instances: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self::with_configured(
            instances,
            std::iter::empty::<&str>(),
            std::iter::empty::<&str>(),
        )
    }

    pub fn with_configured<I, S, C, T, P, U>(instances: I, configured: C, pat: P) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
        C: IntoIterator<Item = T>,
        T: AsRef<str>,
        P: IntoIterator<Item = U>,
        U: AsRef<str>,
    {
        let norm = |h: &str| authority(h);
        Self {
            instances: instances
                .into_iter()
                .filter_map(|h| norm(h.as_ref()))
                .collect(),
            configured: configured
                .into_iter()
                .filter_map(|h| norm(h.as_ref()))
                .collect(),
            pat: pat.into_iter().filter_map(|h| norm(h.as_ref())).collect(),
            gateways: Vec::new(),
        }
    }

    /// The Fjord instances in the configuration. A config that cannot be read
    /// adds nothing: the remote then keeps its own name.
    pub fn configured() -> Self {
        match crate::config::hosts::Hosts::load() {
            Ok(h) => {
                let mut known = Self::with_configured(
                    h.fjord_instance_urls(),
                    h.hosts.keys(),
                    h.hosts
                        .iter()
                        .filter(|(_, host)| host.auth_kind == crate::config::hosts::AuthKind::Pat)
                        .map(|(name, _)| name),
                );
                known.gateways = h
                    .hosts
                    .iter()
                    .filter(|(_, host)| {
                        host.auth_kind == crate::config::hosts::AuthKind::FjordAccount
                    })
                    .filter_map(|(name, host)| {
                        host.fjord_account
                            .as_ref()
                            .map(|fa| super::gateway::Gateway {
                                platform: fa.platform_url.clone(),
                                instance: fa.default_instance_id.clone(),
                                host: name.clone(),
                            })
                    })
                    .collect();
                known
            }
            Err(_) => Self::default(),
        }
    }

    fn is_instance(&self, authority: &str) -> bool {
        self.instances.iter().any(|h| h == authority)
    }

    fn is_pat(&self, authority: &str) -> bool {
        self.pat.iter().any(|h| h == authority)
    }

    fn is_configured(&self, authority: &str) -> bool {
        self.configured.iter().any(|h| h == authority)
    }
}

/// The clone's repository, if it has one. Another instance's gateway remote is
/// an error, unless `explicit_repo` (`-R`) already names the repository.
pub fn discover_optional(
    preferred_host: Option<&str>,
    explicit_repo: bool,
) -> Result<Option<RemoteRepo>> {
    match discover(preferred_host) {
        Ok(remote) => Ok(Some(remote)),
        Err(e)
            if !explicit_repo
                && e.downcast_ref::<super::gateway::InstanceMismatch>()
                    .is_some() =>
        {
            Err(e)
        }
        Err(_) => Ok(None),
    }
}

/// Find a Forgejo repo for the current directory.
///
/// Preference order: explicit `--repo`/`-R` (handled by the caller), then
/// `upstream` remote, then `origin`, then any other remote.
pub fn discover(preferred_host: Option<&str>) -> Result<RemoteRepo> {
    let remotes = list_remotes()?;
    if remotes.is_empty() {
        return Err(anyhow!(
            "no git remotes found; pass `-R <owner>/<name>` or run inside a clone"
        ));
    }

    // upstream first, then origin, then the rest in stable order.
    let mut ordered: Vec<&(String, String)> = remotes
        .iter()
        .filter(|(n, _)| n == "upstream")
        .chain(remotes.iter().filter(|(n, _)| n == "origin"))
        .chain(
            remotes
                .iter()
                .filter(|(n, _)| n != "upstream" && n != "origin"),
        )
        .collect();
    // Deduplicate while preserving order.
    ordered.dedup_by(|a, b| a.0 == b.0);

    let known = KnownForges::configured();
    let mut last_err: Option<anyhow::Error> = None;
    // Without `--host`, another instance's remote is an error, never skipped.
    let mut mismatch = None;
    for (_, url) in ordered {
        match parse_remote_with(url, &known) {
            Ok(r) => {
                if preferred_host.is_none_or(|h| authority(h) == authority(&r.host)) {
                    return Ok(r);
                }
            }
            Err(e)
                if e.downcast_ref::<super::gateway::InstanceMismatch>()
                    .is_some() =>
            {
                if preferred_host.is_none() {
                    return Err(e);
                }
                mismatch = Some(e);
            }
            Err(e) => last_err = Some(e),
        }
    }

    Err(mismatch
        .or(last_err)
        .unwrap_or_else(|| anyhow!("no remote matched a known Forgejo host"))
        .context("could not infer the repository from git remotes"))
}

pub(super) fn list_remotes() -> Result<Vec<(String, String)>> {
    let out = super::command()
        .args(["remote", "-v"])
        .output()
        .context("running `git remote -v`")?;
    if !out.status.success() {
        // Not a git repo, or git is missing. Return an empty list; the caller
        // surfaces a friendlier message.
        return Ok(Vec::new());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut seen: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        // Format: "<name>\t<url> (fetch|push)"
        let Some((name_url, _)) = line.rsplit_once(' ') else {
            continue;
        };
        let Some((name, url)) = name_url.split_once('\t') else {
            continue;
        };
        let entry = (name.to_string(), url.to_string());
        if !seen.iter().any(|(n, _)| n == &entry.0) {
            seen.push(entry);
        }
    }
    Ok(seen)
}

/// Parse `owner/name` and host out of a git remote URL.
///
/// Accepts:
/// - `https://host/owner/name(.git)?`
/// - `ssh://git@host(:port)?/owner/name(.git)?`
/// - `git@host:owner/name(.git)?`  (scp-like form)
///
/// An SSH remote on `ssh.<forge>` resolves to `<forge>` only when `<forge>` is
/// a configured Fjord instance (see [`KnownForges`]).
pub fn parse_remote(url: &str) -> Result<RemoteRepo> {
    parse_remote_with(url, &KnownForges::configured())
}

/// [`parse_remote`] against an explicit set of known forges.
pub fn parse_remote_with(url: &str, known: &KnownForges) -> Result<RemoteRepo> {
    let url = url.trim();

    // scp-like: git@host:owner/name(.git)?
    if !url.contains("://") {
        if let Some((user_host, path)) = url.split_once(':') {
            let host = user_host
                .rsplit_once('@')
                .map(|(_, h)| h)
                .unwrap_or(user_host);
            let host = authority(host).ok_or_else(|| anyhow!("remote has no host"))?;
            // The scp form is always an SSH transport.
            let host = ssh_web_host(&host, known);
            return split_path(&host, path);
        }
        return Err(anyhow!("can't parse remote URL: {url}"));
    }

    let parsed = url::Url::parse(url).with_context(|| format!("parsing remote URL '{url}'"))?;
    if let Some(result) = super::gateway::parse(&parsed, &known.gateways) {
        return result;
    }
    let host =
        authority(parsed.as_str()).ok_or_else(|| anyhow!("remote URL has no host: {url}"))?;
    // Only an `ssh://` URL is an SSH transport. `https://ssh.example/...` is a
    // real web host and keeps its name.
    let host = if parsed.scheme() == "ssh" {
        ssh_web_host(&host, known)
    } else {
        host
    };
    let path = parsed.path();
    split_path(&host, path)
}

/// Resolve the web/API host for an SSH transport remote.
///
/// A Fjord forge serves git SSH on a separate, portless `ssh.<forge>` name,
/// while its web and API live at the parent `<forge>`. Callers use the parsed
/// host as the API host, so strip the `ssh.` label, but only when the parent is
/// a configured Fjord instance: any other `ssh.<name>` may be a real, different forge, and
/// guessing would send its credentials and API calls to the wrong host. The
/// caller gates this to SSH transports.
fn ssh_web_host(host: &str, known: &KnownForges) -> String {
    match host.strip_prefix("ssh.") {
        // A host that is itself a configured forge keeps its own identity, and
        // so does one whose parent is also a stored host entry: route() would
        // prefer that exact entry over the Fjord gateway, so the pairing is
        // ambiguous and is left to --host or -R.
        Some(parent)
            if known.is_instance(parent)
                && !known.is_pat(parent)
                && !known.is_configured(host)
                && !known.is_instance(host) =>
        {
            parent.to_string()
        }
        _ => host.to_string(),
    }
}

fn split_path(host: &str, path: &str) -> Result<RemoteRepo> {
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let Some((owner, name)) = path.split_once('/') else {
        return Err(anyhow!("remote path '{path}' is not 'owner/name'"));
    };
    // A colon in owner/name means the scp-form split left a stray segment in
    // the path (e.g. `git@host:2222:owner/name` splits on the first colon, so
    // `owner` would silently become `2222:owner`). Reject it instead of
    // targeting the wrong repository; a real owner or name never contains ':'.
    if owner.is_empty()
        || name.is_empty()
        || name.contains('/')
        || owner.contains(':')
        || name.contains(':')
    {
        return Err(anyhow!("remote path '{path}' is not 'owner/name'"));
    }
    Ok(RemoteRepo {
        host: host.to_string(),
        owner: owner.to_string(),
        name: name.to_string(),
    })
}

#[cfg(test)]
#[path = "remote_discover_tests.rs"]
mod discover_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_with_dot_git() {
        let r = parse_remote("https://rasterhub.com/rasterstate/fj.git").unwrap();
        assert_eq!(r.host, "rasterhub.com");
        assert_eq!(r.owner, "rasterstate");
        assert_eq!(r.name, "fj");
    }

    #[test]
    fn https_no_dot_git() {
        let r = parse_remote("https://rasterhub.com/rasterstate/fj").unwrap();
        assert_eq!(r.slug(), "rasterstate/fj");
    }

    #[test]
    fn ssh_url_with_port() {
        let r = parse_remote("ssh://git@rasterhub.com:2222/rasterstate/fj.git").unwrap();
        assert_eq!(r.host, "rasterhub.com");
        assert_eq!(r.slug(), "rasterstate/fj");
    }

    #[test]
    fn scp_like() {
        let r = parse_remote("git@rasterhub.com:rasterstate/fj.git").unwrap();
        assert_eq!(r.host, "rasterhub.com");
        assert_eq!(r.slug(), "rasterstate/fj");
    }

    #[test]
    fn rejects_non_repo_path() {
        assert!(parse_remote("https://example.com/").is_err());
        assert!(parse_remote("https://example.com/just-one-segment").is_err());
    }

    #[test]
    fn rejects_deep_path() {
        assert!(parse_remote("https://example.com/a/b/c").is_err());
    }

    fn forges(hosts: &[&str]) -> KnownForges {
        KnownForges::new(hosts)
    }

    #[test]
    fn ssh_url_strips_ssh_label_for_a_known_forge() {
        // Fjord forge: git SSH lives on `ssh.<forge>`, web/API on `<forge>`.
        let k = forges(&["commons.fjord.host"]);
        let r = parse_remote_with("ssh://git@ssh.commons.fjord.host/skyview-ptsa/site.git", &k)
            .unwrap();
        assert_eq!(r.host, "commons.fjord.host");
        assert_eq!(r.slug(), "skyview-ptsa/site");
    }

    #[test]
    fn scp_strips_ssh_label_for_a_known_forge() {
        let k = forges(&["commons.fjord.host"]);
        let r = parse_remote_with("git@ssh.commons.fjord.host:skyview-ptsa/site.git", &k).unwrap();
        assert_eq!(r.host, "commons.fjord.host");
        assert_eq!(r.slug(), "skyview-ptsa/site");
    }

    #[test]
    fn ssh_url_keeps_its_identity_when_the_parent_is_not_known() {
        // `ssh.other.example` may be a real forge of its own; with no evidence
        // that `other.example` is the same forge, the remote keeps its name.
        let k = forges(&["commons.fjord.host"]);
        let r = parse_remote_with("ssh://git@ssh.other.example/owner/name.git", &k).unwrap();
        assert_eq!(r.host, "ssh.other.example");
        assert_eq!(r.slug(), "owner/name");
        let r =
            parse_remote_with("ssh://git@ssh.other.example/owner/name.git", &forges(&[])).unwrap();
        assert_eq!(r.host, "ssh.other.example");
    }

    #[test]
    fn scp_keeps_its_identity_when_the_parent_is_not_known() {
        let k = forges(&["commons.fjord.host"]);
        let r = parse_remote_with("git@ssh.other.example:owner/name.git", &k).unwrap();
        assert_eq!(r.host, "ssh.other.example");
        assert_eq!(r.slug(), "owner/name");
        let r = parse_remote_with("git@ssh.other.example:owner/name.git", &forges(&[])).unwrap();
        assert_eq!(r.host, "ssh.other.example");
    }

    #[test]
    fn a_configured_ssh_named_forge_keeps_its_own_identity() {
        // `ssh.example` configured as a forge in its own right stays itself,
        // even when `example` is also configured.
        let k = forges(&["ssh.example", "example"]);
        let r = parse_remote_with("git@ssh.example:owner/name.git", &k).unwrap();
        assert_eq!(r.host, "ssh.example");
        // A separately configured (PAT) forge named ssh.example, beside a Fjord
        // instance at example, keeps its own name.
        let k =
            KnownForges::with_configured(["example"], ["ssh.example", "example"], ["ssh.example"]);
        let r = parse_remote_with("git@ssh.example:owner/name.git", &k).unwrap();
        assert_eq!(r.host, "ssh.example");
        let k = forges(&["ssh.example"]);
        let r = parse_remote_with("git@ssh.example:owner/name.git", &k).unwrap();
        assert_eq!(r.host, "ssh.example");
    }

    #[test]
    fn https_ssh_prefixed_host_is_untouched_even_when_the_parent_is_known() {
        // An `https://ssh.example/...` remote is a real web host, not a git-SSH
        // endpoint; its name stays as it is.
        let r =
            parse_remote_with("https://ssh.example/owner/name.git", &forges(&["example"])).unwrap();
        assert_eq!(r.host, "ssh.example");
        assert_eq!(r.slug(), "owner/name");
    }

    #[test]
    fn bare_ssh_host_without_dot_is_untouched() {
        // Only a `ssh.` label resolves; a bare `ssh` host (e.g. an ssh_config
        // alias) has no parent to fall back to.
        let r = parse_remote_with("ssh://git@ssh/owner/name.git", &forges(&["ssh", ""])).unwrap();
        assert_eq!(r.host, "ssh");
        assert_eq!(r.slug(), "owner/name");
    }

    #[test]
    fn a_parent_that_is_also_a_stored_host_entry_is_ambiguous_and_not_stripped() {
        // route() prefers an exact host entry over the Fjord gateway, so with a
        // stale PAT entry for the parent the remote keeps its own name.
        let k = KnownForges::with_configured(
            ["commons.fjord.host"],
            ["commons.fjord.host"],
            ["commons.fjord.host"],
        );
        let r = parse_remote_with("git@ssh.commons.fjord.host:o/r.git", &k).unwrap();
        assert_eq!(r.host, "ssh.commons.fjord.host");
        // The same host key held by the Fjord Account itself is no ambiguity.
        let k = KnownForges::with_configured(
            ["commons.fjord.host"],
            ["commons.fjord.host"],
            std::iter::empty::<&str>(),
        );
        let r = parse_remote_with("git@ssh.commons.fjord.host:o/r.git", &k).unwrap();
        assert_eq!(r.host, "commons.fjord.host");
    }

    #[test]
    fn known_forge_with_a_web_port_is_not_guessed() {
        // The ssh remote carries no web port, so `ssh.forge.example` cannot be
        // tied to `forge.example:3001`; it keeps its name.
        let k = forges(&["forge.example:3001"]);
        let r = parse_remote_with("git@ssh.forge.example:owner/name.git", &k).unwrap();
        assert_eq!(r.host, "ssh.forge.example");
    }

    #[test]
    fn known_forges_are_normalized_like_remote_hosts() {
        let k = forges(&["Commons.Fjord.Host", "https://other.example"]);
        assert!(k.is_instance("commons.fjord.host"));
        assert!(k.is_instance("other.example"));
        assert!(!k.is_instance("ssh.other.example"));
    }

    #[test]
    fn preferred_host_matches_resolved_web_host() {
        // `discover` compares `authority(--host)` against the parsed remote
        // host. With the ssh. label resolved, a `--host commons.fjord.host`
        // matches a `ssh.commons.fjord.host` git remote.
        let k = forges(&["commons.fjord.host"]);
        let r = parse_remote_with("ssh://git@ssh.commons.fjord.host/skyview-ptsa/site.git", &k)
            .unwrap();
        assert_eq!(
            authority("commons.fjord.host").as_deref(),
            Some(r.host.as_str())
        );
    }

    #[test]
    fn rejects_scp_with_stray_colon() {
        // The scp split is on the first colon, so a stray `:port:` would leave
        // a colon in the owner. Reject rather than target `2222:rasterstate/fj`.
        assert!(parse_remote("git@rasterhub.com:2222:rasterstate/fj.git").is_err());
    }
}

#[cfg(test)]
#[path = "remote_routing_tests.rs"]
mod routing_tests;
