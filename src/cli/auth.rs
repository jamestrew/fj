use anyhow::{anyhow, Context, Result};
use clap::{Args, Subcommand};

use crate::api;
use crate::auth as token_store;
use crate::cli::auth_probe::{build_probe_client, probe_server, record_server, server_label};
use crate::cli::{auth_group, auth_login, auth_proxy, auth_setup_git};
use crate::config::hosts::Hosts;
use crate::output;

#[derive(Debug, Args)]
pub struct AuthCmd {
    #[command(subcommand)]
    pub command: AuthSub,
}

#[derive(Debug, Subcommand)]
pub enum AuthSub {
    /// Authenticate with a Forgejo host. Stores the token in your OS keychain, or a 0600 file fallback.
    Login(LoginArgs),
    /// Show which hosts you're signed in to.
    Status(StatusArgs),
    /// Forget the token for a host.
    Logout(LogoutArgs),
    /// List configured hosts.
    List,
    /// Set the default host for commands that omit `--host`.
    Switch(SwitchArgs),
    /// Print the stored token for a host (for scripting).
    Token(TokenArgs),
    /// Re-verify the stored token. Replaces it if a new one is given.
    Refresh(RefreshArgs),
    /// Import a Forgejo web session cookie for cookie-gated Actions web routes
    /// such as watch (a PAT is rejected by web routes; see fj#103).
    Session(SessionArgs),
    /// Install a git credential helper that uses fj's stored token.
    SetupGit(SetupGitArgs),
    #[command(hide = true)]
    GitCredential(super::auth_git_credential::Args),
    /// Organize hosts into named groups (a label only; auth is unaffected).
    Group(auth_group::GroupCmd),
    /// Store credentials for a reverse proxy that guards the forge with HTTP
    /// Basic authentication. Separate from the forge token.
    #[command(after_long_help = auth_proxy::LONG_HELP)]
    Proxy(auth_proxy::ProxyArgs),
}

#[derive(Debug, Args)]
pub struct SessionArgs {
    /// Forgejo host the session belongs to (defaults to the current host).
    #[arg(long)]
    pub host: Option<String>,
    /// The `i_like_gitea` session cookie value, copied from a signed-in
    /// browser. Prefer `--with-cookie` (stdin) to keep it out of shell history.
    #[arg(long, hide_env_values = true)]
    pub cookie: Option<String>,
    /// Read the cookie value from stdin.
    #[arg(long, conflicts_with = "cookie")]
    pub with_cookie: bool,
    /// Forget the stored session for the host instead of importing one.
    #[arg(long, conflicts_with_all = ["cookie", "with_cookie"])]
    pub clear: bool,
}

#[derive(Debug, Args)]
pub struct TokenArgs {
    /// Forgejo host whose token to print (defaults to the current host)
    #[arg(long)]
    pub host: Option<String>,
    /// Print the token even if stdout is a terminal (default refuses to, to
    /// avoid accidental shoulder-surfing in shell history).
    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct RefreshArgs {
    /// Forgejo host whose token to re-verify (defaults to the current host)
    #[arg(long)]
    pub host: Option<String>,
    /// Replace the stored token. If omitted, fj just re-verifies the existing one.
    #[arg(long)]
    pub token: Option<String>,
    /// Read replacement token from stdin.
    #[arg(long, conflicts_with = "token")]
    pub with_token: bool,
}

#[derive(Debug, Args)]
pub struct SetupGitArgs {
    /// Forgejo host to configure the credential helper for (defaults to the current host)
    #[arg(long)]
    pub host: Option<String>,
    /// Print the recommended git config commands without applying them.
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Args)]
pub struct LoginArgs {
    /// Hostname to log in to (e.g. `rasterhub.com`). Ignored in --fjord
    /// mode; the platform URL is used as the host identity instead.
    #[arg(long)]
    pub host: Option<String>,
    /// Pass the token as a flag instead of through stdin / interactive prompt.
    #[arg(long, hide_env_values = true)]
    pub token: Option<String>,
    /// Read the token from stdin (useful for piping `cat token.txt | fj auth login --with-token`).
    #[arg(long, conflicts_with = "token")]
    pub with_token: bool,
    /// Git protocol to use when cloning from this host.
    #[arg(long, value_parser = ["https", "ssh"], default_value = "https")]
    pub git_protocol: String,
    /// Sign in with Fjord Account credentials (email + password + optional
    /// TOTP) rather than a Forgejo personal access token. The resulting
    /// session bearer is used to talk to every Forgejo instance owned by
    /// this account, via the fjord-platform gateway. Use `fj instances`
    /// after signing in to list and pick an instance.
    #[arg(long, conflicts_with_all = ["token", "with_token"])]
    pub fjord: bool,
    /// Manual / no-browser sign-in for a Fjord Account on an SSO/OIDC
    /// deployment: instead of capturing the redirect on a local loopback
    /// listener (which only works when your browser is on the SAME machine as
    /// `fj`), print the sign-in URL, let you sign in on ANY device, and paste
    /// the redirected URL (or the bare code) back. Use this when `fj` runs on a
    /// remote server or your browser is on a separate device (e.g. an iPad).
    /// Fjord mode only.
    #[arg(long, visible_alias = "no-browser", requires = "fjord")]
    pub manual: bool,
    /// Durable cross-device sign-in for a Fjord Account on an SSO/OIDC
    /// deployment via the OAuth 2.0 Device Authorization Grant (RFC 8628).
    /// `fj` shows a short code and a link (plus a scannable QR code); you open
    /// it on ANY device (phone, iPad, another laptop), approve, and `fj` picks
    /// up the session automatically (no loopback, no copy-paste). This is the
    /// durable replacement for `--manual` when your browser is on a different
    /// device than `fj`, and it's auto-selected on a headless / SSH session.
    /// Fjord mode only.
    #[arg(long, requires = "fjord", conflicts_with = "manual")]
    pub device: bool,
    /// fjord-platform deployment URL to sign in against. Defaults to the
    /// production deployment. Use this for local dev (`http://localhost:5180`)
    /// or to point at a staging environment.
    #[arg(long, requires = "fjord", value_name = "URL")]
    pub platform_url: Option<String>,
}

#[derive(Debug, Args)]
pub struct StatusArgs {
    /// Show the token (still doesn't read it from disk; pulled from keychain).
    #[arg(long)]
    pub show_token: bool,
}

#[derive(Debug, Args)]
pub struct LogoutArgs {
    /// Hostname to remove. Required when more than one host is configured.
    #[arg(long)]
    pub host: Option<String>,
}

#[derive(Debug, Args)]
pub struct SwitchArgs {
    /// Hostname to make the new default.
    pub host: String,
}

pub async fn run(cmd: AuthCmd, global_host: Option<&str>) -> Result<()> {
    match cmd.command {
        AuthSub::Login(mut args) => {
            if args.host.is_none() {
                args.host = global_host.map(str::to_string);
            }
            auth_login::login(args).await
        }
        AuthSub::Status(args) => status(args, global_host).await,
        AuthSub::Logout(args) => logout(args, global_host),
        AuthSub::List => list(),
        AuthSub::Switch(args) => switch(args),
        AuthSub::Token(args) => token(args, global_host),
        AuthSub::Refresh(args) => refresh(args, global_host).await,
        AuthSub::Session(args) => session(args, global_host),
        AuthSub::SetupGit(args) => {
            let args = SetupGitArgs {
                host: effective_host(args.host, global_host),
                ..args
            };
            auth_setup_git::setup_git(args)
        }
        AuthSub::GitCredential(args) => super::auth_git_credential::run(args).await,
        AuthSub::Group(cmd) => auth_group::run(cmd, global_host),
        AuthSub::Proxy(mut args) => {
            args.host = effective_host(args.host, global_host);
            auth_proxy::run(args)
        }
    }
}

fn effective_host(local: Option<String>, global: Option<&str>) -> Option<String> {
    local.or_else(|| global.map(str::to_string))
}

fn generic_env_allowed_for_resolved_host(
    hosts: &Hosts,
    host: &str,
    explicit_host: Option<&str>,
) -> bool {
    if explicit_host.is_none() {
        return true;
    }
    matches!(hosts.resolve_host(None), Ok(default) if default == host)
}

fn pat_env_token_for_status(host: &str, allow_generic_env: bool) -> Option<String> {
    token_store::env_token_for_host(host).or_else(|| {
        if allow_generic_env {
            token_store::env_token()
        } else {
            None
        }
    })
}

fn session(mut args: SessionArgs, global_host: Option<&str>) -> Result<()> {
    args.host = effective_host(args.host, global_host);
    let hosts = Hosts::load()?;
    let explicit_host = args.host.clone();
    let host = hosts.resolve_host(args.host.as_deref())?.to_string();
    let allow_generic_env =
        generic_env_allowed_for_resolved_host(&hosts, &host, explicit_host.as_deref());

    if args.clear {
        token_store::delete_session_cookie(&host)?;
        println!("✓ Cleared the stored web session for {host}");
        return Ok(());
    }

    let cookie = if let Some(c) = args.cookie {
        c
    } else if args.with_cookie {
        use std::io::Read;
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        buf.trim().to_string()
    } else if let Some(cookie) = token_store::env_session_for_import(&host, allow_generic_env) {
        cookie
    } else {
        return Err(anyhow!(
            "pass the session cookie via --cookie, --with-cookie to read it from stdin, \
             or FJ_SESSION for the default host / {} for this host. \
             Copy the `i_like_gitea` cookie value from a signed-in browser.",
            token_store::host_env_session_var(&host)
        ));
    };
    if cookie.is_empty() {
        return Err(anyhow!("empty cookie value; nothing stored"));
    }

    let storage = token_store::store_session_cookie(&host, &cookie)?;
    if let token_store::TokenStoreLocation::File(path) = storage {
        println!(
            "! Keychain unavailable; stored session in {}",
            path.display()
        );
    }
    println!("✓ Imported web session for {host}. Cookie-gated Actions web routes will use it.");
    Ok(())
}

fn token(mut args: TokenArgs, global_host: Option<&str>) -> Result<()> {
    use std::io::IsTerminal;
    args.host = effective_host(args.host, global_host);
    let hosts = Hosts::load()?;
    let host_name = hosts.resolve_host(args.host.as_deref())?.to_string();
    let cfg = hosts
        .hosts
        .get(&host_name)
        .cloned()
        .ok_or_else(|| anyhow!("host '{host_name}' not configured"))?;
    let token = match cfg.auth_kind {
        crate::config::hosts::AuthKind::Pat => token_store::load_token(&host_name)?
            .ok_or_else(|| anyhow!("no token stored for {host_name}; run `fj auth login`"))?,
        crate::config::hosts::AuthKind::FjordAccount => {
            let fa = cfg.fjord_account.as_ref().ok_or_else(|| {
                anyhow!("host '{host_name}' is fjord_account but missing fjord_account config")
            })?;
            token_store::load_fjord_bearer(&fa.platform_url)?.ok_or_else(|| {
                anyhow!(
                    "no Fjord Account session stored for {}; run `fj auth login --fjord`",
                    fa.platform_url
                )
            })?
        }
    };
    if std::io::stdout().is_terminal() && !args.force {
        return Err(anyhow!(
            "refusing to print a plaintext token to a terminal; pipe to a file/command, or pass --force"
        ));
    }
    println!("{token}");
    Ok(())
}

async fn refresh(mut args: RefreshArgs, global_host: Option<&str>) -> Result<()> {
    args.host = effective_host(args.host, global_host);
    let hosts = Hosts::load()?;
    let host = hosts.resolve_host(args.host.as_deref())?.to_string();
    let mut cfg = hosts
        .hosts
        .get(&host)
        .cloned()
        .ok_or_else(|| anyhow!("host '{host}' not configured"))?;

    // A Fjord Account session refreshes via its OIDC refresh token (silent, no
    // browser) when one is stored. A credentials-flow session has no refresh
    // token, so it still points the user back at `fj auth login --fjord`.
    if matches!(cfg.auth_kind, crate::config::hosts::AuthKind::FjordAccount) {
        if args.token.is_some() || args.with_token {
            return Err(anyhow!(
                "a Fjord Account session can't be refreshed with a pasted token; \
                 `fj auth refresh` renews it silently from the stored session."
            ));
        }
        let fa = cfg.fjord_account.as_ref().ok_or_else(|| {
            anyhow!("host '{host}' is fjord_account but missing fjord_account config")
        })?;
        let has_refresh = token_store::load_fjord_bearer(&fa.platform_url)?
            .as_deref()
            .map(|b| crate::fjord::oidc::valid_refresh_token(&fa.platform_url, b))
            .transpose()?
            .flatten()
            .is_some();
        if !has_refresh {
            return Err(anyhow!(
                "this Fjord Account session has no refresh token (it predates SSO refresh, or \
                 was created by the email/password flow). Re-run `fj auth login --fjord`."
            ));
        }
        crate::fjord::oidc::refresh_session(&fa.platform_url).await?;
        println!(
            "{} Refreshed the Fjord Account session for {}",
            output::bold("✓"),
            output::bold(&fa.platform_url)
        );
        return Ok(());
    }

    let new_token = if let Some(t) = args.token {
        Some(t)
    } else if args.with_token {
        use std::io::Read;
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        Some(buf.trim().to_string())
    } else {
        None
    };

    let token = match &new_token {
        Some(t) => t.clone(),
        None => token_store::load_token(&host)?
            .ok_or_else(|| anyhow!("no token stored; pass --token to set one"))?,
    };

    let allow_generic_env =
        generic_env_allowed_for_resolved_host(&hosts, &host, args.host.as_deref());
    crate::config::metadata::apply_transport(&hosts, &mut cfg, args.host.as_deref())?;
    let proxy = crate::client::proxy_credential_for_host(&host, &cfg, allow_generic_env)?;
    let probe = build_probe_client(&host, &cfg, &token, proxy)?;
    let me = api::user::current(&probe)
        .await
        .context("verifying token against /api/v1/user")?;

    // Re-establish which forge this is: a server can be upgraded (or swapped)
    // between logins, and commands gate optional routes on what is recorded.
    let server = probe_server(&probe).await;
    let mut hosts = hosts;
    if let Some(entry) = hosts.hosts.get_mut(&host) {
        record_server(entry, &server);
        hosts.save()?;
    }
    println!("  Server: {}", server_label(&server));

    if new_token.is_some() {
        let storage = token_store::store_token(&host, &token)?;
        if let token_store::TokenStoreLocation::File(path) = storage {
            println!("! Keychain unavailable; stored token in {}", path.display());
        }
        println!("✓ Replaced token for {host} (verified as {})", me.login);
    } else {
        println!("✓ Token for {host} is still valid (user: {})", me.login);
    }
    Ok(())
}

async fn status(args: StatusArgs, global_host: Option<&str>) -> Result<()> {
    let hosts = Hosts::load()?;
    if hosts.hosts.is_empty() {
        println!("You are not signed in to any Forgejo hosts. Run `fj auth login`.");
        return Ok(());
    }
    let selected: Vec<String> = if let Some(host_name) = global_host {
        vec![hosts.resolve_host(Some(host_name))?.to_string()]
    } else {
        hosts.hosts.keys().cloned().collect()
    };
    for name in selected {
        let host = hosts
            .hosts
            .get(&name)
            .ok_or_else(|| anyhow!("host '{name}' not configured"))?;
        let allow_generic_env = generic_env_allowed_for_resolved_host(&hosts, &name, global_host);
        let current_marker = if hosts.current.as_deref() == Some(name.as_str()) {
            output::bold(" (current)")
        } else {
            String::new()
        };
        println!("{}{current_marker}", output::bold(&name));
        let token_present = match host.auth_kind {
            crate::config::hosts::AuthKind::Pat => {
                pat_env_token_for_status(&name, allow_generic_env).is_some()
                    || token_store::load_token(&name)?.is_some()
            }
            crate::config::hosts::AuthKind::FjordAccount => host
                .fjord_account
                .as_ref()
                .map(|fa| token_store::load_fjord_bearer(&fa.platform_url))
                .transpose()?
                .flatten()
                .is_some(),
        };
        let scheme_label = match host.auth_kind {
            crate::config::hosts::AuthKind::Pat => "Forgejo PAT",
            crate::config::hosts::AuthKind::FjordAccount => "Fjord Account",
        };
        println!("  Auth: {scheme_label}");
        match host.user.as_deref() {
            Some(u) => println!("  ✓ Logged in as {u}"),
            None => println!("  ✓ Host configured"),
        }
        if let Some(fa) = host.fjord_account.as_ref() {
            println!("  Platform URL: {}", fa.platform_url);
            let sign_in = match fa.auth_flow.as_deref() {
                Some("oidc") => "SSO / OIDC",
                _ => "email + password",
            };
            let refresh_present = token_store::load_fjord_bearer(&fa.platform_url)?
                .as_deref()
                .map(|b| crate::fjord::oidc::valid_refresh_token(&fa.platform_url, b))
                .transpose()?
                .flatten()
                .is_some();
            println!(
                "  Sign-in: {sign_in}{}",
                if refresh_present {
                    " (silent refresh available)"
                } else {
                    ""
                }
            );
            match fa.default_instance_id.as_deref() {
                Some(id) => {
                    let display = fa.default_instance_display_name.as_deref().unwrap_or("");
                    println!(
                        "  Default instance: {id}{}",
                        if display.is_empty() {
                            String::new()
                        } else {
                            format!(" ({display})")
                        }
                    );
                }
                None => println!(
                    "  Default instance: {}",
                    output::dim("none (run `fj instances list` then `fj instances use <id>`)")
                ),
            }
        }
        println!(
            "  ✓ Token: {}",
            if token_present {
                if matches!(host.auth_kind, crate::config::hosts::AuthKind::Pat)
                    && pat_env_token_for_status(&name, allow_generic_env).is_some()
                {
                    "present in environment"
                } else {
                    "present in token store"
                }
            } else {
                "missing"
            }
        );
        // Web session (cookie) for Actions web routes is separate from the
        // API token: a host can have a valid PAT and still lack a session.
        let session_present =
            token_store::session_cookie_for_host(&name, allow_generic_env)?.is_some();
        let session_label = if session_present {
            "present (Actions web routes)".to_string()
        } else {
            output::dim("none (run `fj auth session` to enable Actions watch on private repos)")
        };
        println!("  Web session: {session_label}");
        if args.show_token {
            use std::io::IsTerminal;
            if std::io::stdout().is_terminal() {
                println!(
                    "  Token value: {}",
                    output::dim("(hidden; pipe to a file or use `fj auth token --force`)")
                );
            } else {
                let t = match host.auth_kind {
                    crate::config::hosts::AuthKind::Pat => {
                        pat_env_token_for_status(&name, allow_generic_env)
                            .or(token_store::load_token(&name)?)
                    }
                    crate::config::hosts::AuthKind::FjordAccount => host
                        .fjord_account
                        .as_ref()
                        .and_then(|fa| token_store::load_fjord_bearer(&fa.platform_url).transpose())
                        .transpose()?,
                };
                if let Some(t) = t {
                    println!("  Token value: {t}");
                }
            }
        }
        for line in auth_proxy::server_and_proxy_lines(
            host,
            crate::client::proxy_credential_for_host(&name, host, allow_generic_env)?.is_some(),
        ) {
            println!("  {line}");
        }
        println!("  Git protocol: {}", host.git_protocol);
        if let Some(line) = auth_group::status_line(&hosts, &name) {
            println!("{line}");
        }
    }
    Ok(())
}

fn logout(mut args: LogoutArgs, global_host: Option<&str>) -> Result<()> {
    args.host = effective_host(args.host, global_host);
    let mut hosts = Hosts::load()?;
    let target = match args.host {
        Some(h) => hosts.resolve_host(Some(&h))?.to_string(),
        None => {
            if hosts.hosts.len() != 1 {
                return Err(anyhow!(
                    "multiple hosts configured; pass `--host <hostname>`"
                ));
            }
            hosts.hosts.keys().next().cloned().unwrap()
        }
    };
    // Secrets first: if the keychain refuses a delete, the host stays configured
    // so running logout again can finish.
    if hosts
        .remove_after_cleanup(&target, |host| delete_host_secrets(host, &target))?
        .is_none()
    {
        return Err(anyhow!("no entry for host '{target}'"));
    }
    hosts.save()?;
    println!("✓ Logged out of {target}");
    Ok(())
}

/// Delete every secret the host's auth scheme stores. Each delete is attempted
/// even if an earlier one failed; the first failure is returned.
fn delete_host_secrets(host: &crate::config::hosts::Host, target: &str) -> Result<()> {
    let mut results = Vec::new();
    match host.auth_kind {
        crate::config::hosts::AuthKind::Pat => {
            results.push(token_store::delete_token(target));
            // The proxy password is a secret of its own, under its own key.
            results.push(token_store::delete_proxy_password(target));
        }
        crate::config::hosts::AuthKind::FjordAccount => {
            if let Some(fa) = host.fjord_account.as_ref() {
                results.push(token_store::delete_fjord_bearer(&fa.platform_url));
                results.push(token_store::delete_fjord_refresh(&fa.platform_url));
            }
        }
    }
    results.into_iter().collect::<Result<Vec<_>>>().map(|_| ())
}

fn list() -> Result<()> {
    let hosts = Hosts::load()?;
    if hosts.hosts.is_empty() {
        println!("(no hosts configured)");
        return Ok(());
    }
    let (headers, rows) = auth_group::host_table(&hosts);
    let table = output::render_table(&headers, &rows);
    print!("{table}");
    Ok(())
}

fn switch(args: SwitchArgs) -> Result<()> {
    let mut hosts = Hosts::load()?;
    let host = hosts.resolve_host(Some(&args.host))?.to_string();
    hosts.set_current(&host)?;
    hosts.save()?;
    println!("✓ Default host is now {}", args.host);
    Ok(())
}
