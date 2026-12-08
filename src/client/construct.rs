use super::*;

impl Client {
    pub fn new(resolved: ResolvedHost) -> Result<Self> {
        if resolved.host.auth_kind == AuthKind::FjordAccount {
            // Any git this command runs must fail fast, not wait on a prompt
            // (fj#222).
            crate::git::note_fjord_host(&resolved.name);
        }
        let (base, auth_scheme, platform_url) = match resolved.host.auth_kind {
            AuthKind::Pat => (
                build_base_url(&resolved.name, &resolved.host)?,
                AuthScheme::Pat,
                None,
            ),
            AuthKind::FjordAccount => {
                let fa = resolved.host.fjord_account.as_ref().ok_or_else(|| {
                    anyhow!(
                        "host '{}' is Fjord-Account but missing fjord_account config",
                        resolved.name
                    )
                })?;
                let instance_id = fa.default_instance_id.as_deref().ok_or_else(|| {
                    anyhow!(
                        "no default Fjord instance selected. \
                         Run `fj instances list` and then `fj instances use <id>`."
                    )
                })?;
                (
                    fjord::gateway_base_url(&fa.platform_url, instance_id)?,
                    AuthScheme::FjordBearer,
                    // Remember where to refresh: the platform origin owns the
                    // OIDC token endpoint and the stored refresh token.
                    Some((
                        fa.platform_url.clone(),
                        crate::config::fjord_profiles::scope(&resolved.name, &resolved.host)?,
                    )),
                )
            }
        };
        // A proxy credential only ever applies to a direct PAT host.
        let proxy = resolved
            .proxy
            .filter(|_| auth_scheme == AuthScheme::Pat)
            .map(Arc::new);
        let http = build_http(proxy.is_some())?;
        let redirect_http = match proxy {
            Some(_) => Some(build_http(false)?),
            None => None,
        };
        let server_seed = resolved
            .host
            .flavor
            .as_deref()
            .map(Flavor::parse)
            .filter(|flavor| *flavor != Flavor::Unidentified)
            .map(|flavor| {
                ServerInfo::new(
                    flavor,
                    resolved.host.server_version.as_deref().unwrap_or(""),
                )
            });
        let token = Arc::new(RwLock::new(resolved.token));
        if let Some(fa) = resolved
            .host
            .fjord_account
            .as_ref()
            .filter(|_| auth_scheme == AuthScheme::FjordBearer)
        {
            if let Some(instance) = fa.default_instance_id.as_deref() {
                crate::git::gateway::record(&fa.platform_url, instance, Arc::clone(&token));
            }
        }
        Ok(Self {
            account: resolved
                .host
                .selected_account
                .clone()
                .map(account::Guard::new)
                .map(Arc::new),
            http,
            host: resolved.name,
            config: Arc::new(resolved.host),
            base,
            token,
            auth_scheme,
            platform_url,
            proxy,
            proxy_mode: Arc::new(AtomicU8::new(ProxyMode::Direct.to_u8())),
            redirect_http,
            server: Arc::new(RwLock::new(None)),
            server_seed,
            #[cfg(test)]
            refresh_hook: None,
        })
    }
}
