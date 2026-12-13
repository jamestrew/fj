//! `fj auth login` — PAT and Fjord Account sign-in flows.

use anyhow::{anyhow, Context, Result};
use dialoguer::{Password, Select};

use crate::api;
use crate::auth as token_store;
use crate::cli::auth::LoginArgs;
use crate::cli::auth_probe::{build_probe_client, probe_server, record_server, server_label};
use crate::cli::instances::{self, CommonsLookup, Listing};
use crate::config::hosts::{AuthKind, FjordAccount, Host, Hosts};
use crate::output;

/// Which sign-in flow `fj auth login` runs. `Prompt` means "ask the user"
/// (the mobile first-run screen): we only reach it interactively when nothing
/// on the command line already disambiguates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoginMode {
    Fjord,
    Pat,
    Prompt,
}

/// Decide the login flow from the flags alone, deferring to a menu only when
/// the invocation is ambiguous AND we have a TTY to drive it. Explicit intent
/// (`--fjord`, or any PAT input like `--host` / `--token` / `--with-token` /
/// `FJ_TOKEN`) skips the menu so scripts and the documented non-interactive
/// paths behave exactly as before. Kept pure so the branching is obvious.
#[cfg_attr(coverage_nightly, coverage(off))]
fn resolve_login_mode(args: &LoginArgs, stdin_is_tty: bool) -> LoginMode {
    if args.fjord {
        return LoginMode::Fjord;
    }
    let pat_input_given = args.host.is_some()
        || args.token.is_some()
        || args.with_token
        || token_store::env_token().is_some();
    if pat_input_given {
        return LoginMode::Pat;
    }
    if stdin_is_tty {
        LoginMode::Prompt
    } else {
        // No flags and no TTY: keep the historical default rather than block
        // on a menu we can't render.
        LoginMode::Pat
    }
}

/// The mobile-style first screen: pick Fjord Account or your own Forgejo.
#[cfg_attr(coverage_nightly, coverage(off))]
fn prompt_login_mode() -> Result<LoginMode> {
    let items = [
        "Fjord Account (email + password)",
        "Your own Forgejo server (access token)",
    ];
    let choice = Select::new()
        .with_prompt("How do you want to sign in?")
        .items(&items)
        .default(0)
        .interact()
        .context("reading sign-in method")?;
    Ok(if choice == 0 {
        LoginMode::Fjord
    } else {
        LoginMode::Pat
    })
}

#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) async fn login(args: LoginArgs) -> Result<()> {
    use std::io::IsTerminal;
    let mode = match resolve_login_mode(&args, std::io::stdin().is_terminal()) {
        LoginMode::Prompt => {
            // The interactive first-run screen: greet with the brand mark
            // above the sign-in menu. Gated on an interactive stdout so a
            // redirected stream never collects the art.
            if std::io::stdout().is_terminal() {
                print!("{}", output::logo::banner());
            }
            prompt_login_mode()?
        }
        concrete => concrete,
    };
    match mode {
        LoginMode::Fjord => login_fjord(args).await,
        LoginMode::Pat => login_pat(args).await,
        LoginMode::Prompt => unreachable!("Prompt is resolved to a concrete mode above"),
    }
}

#[cfg_attr(coverage_nightly, coverage(off))]
async fn login_pat(args: LoginArgs) -> Result<()> {
    let host_input = match args.host.clone() {
        Some(h) => h,
        None => prompt_hostname()?,
    };
    let (hostname, web_url) = normalize_pat_host(&host_input)?;
    // Log in under the stored key (a legacy mixed-case one) rather than add a second entry.
    let existing = Hosts::load()?;
    let hostname = crate::config::metadata::input_key(&existing, &host_input)?.unwrap_or(hostname);
    if crate::config::profiles::has_profiles(&existing, &hostname) {
        return Err(anyhow!("profiled host: use auth login --account"));
    }
    let token = read_token(&args)?;
    if token.trim().is_empty() {
        return Err(anyhow!("token is required"));
    }

    let git_protocol = args.git_protocol.clone();

    // Verify before persisting: never store a token we can't actually use.
    let mut hosts = Hosts::load()?;
    let (mut host, verification_host) =
        pat_login_hosts(hosts.hosts.get(&hostname), git_protocol, web_url);
    // A reverse proxy configured with `fj auth proxy` before this login has
    // to be answered for the verification request to reach the forge at all.
    let allow_generic_env = hosts.current.as_deref().is_none_or(|c| c == hostname);
    let proxy = crate::client::proxy_credential_for_host(&hostname, &host, allow_generic_env)?;
    let probe_client = build_probe_client(&hostname, &verification_host, &token, proxy)?;
    let me = api::user::current(&probe_client)
        .await
        .context("verifying token against /api/v1/user")?;

    // One-shot flavor and version probe. Surfaces an old Forgejo before it
    // manifests as cryptic 404s on later commands, and records which forge
    // this is so later commands gate optional routes without re-deriving it.
    // Never fatal: a server that answers neither version route is recorded as
    // unidentified.
    let server = probe_server(&probe_client).await;

    // Persist host + token.
    host.user = Some(me.login.clone());
    record_server(&mut host, &server);
    hosts.upsert(&hostname, host);
    hosts.save()?;
    let storage = token_store::store_token(&hostname, &token)?;
    print_file_store_notice(&storage);

    println!(
        "{} Logged in to {} as {} ({})",
        output::bold("✓"),
        output::bold(&hostname),
        output::bold(&me.login),
        output::dim(&server_label(&server))
    );
    Ok(())
}

fn pat_login_hosts(
    existing: Option<&Host>,
    git_protocol: String,
    web_url: Option<String>,
) -> (Host, Host) {
    let stored_url = existing.map_or_else(|| web_url.clone(), |h| h.web_url.clone());
    let host = pat_host_entry(existing, None, git_protocol, stored_url);
    let mut verification = host.clone();
    if web_url.is_some() {
        verification.web_url = web_url;
    }
    (host, verification)
}

/// The hosts.toml entry a PAT login writes. Carries over an existing PAT
/// entry's reverse-proxy config, because logging in again (a rotated token)
/// must not silently drop the proxy setup. An entry of another auth kind is
/// replaced outright.
fn pat_host_entry(
    existing: Option<&Host>,
    user: Option<String>,
    git_protocol: String,
    web_url: Option<String>,
) -> Host {
    Host {
        user,
        git_protocol,
        web_url,
        auth_kind: AuthKind::Pat,
        proxy: existing
            .filter(|h| h.auth_kind == AuthKind::Pat)
            .and_then(|h| h.proxy.clone()),
        ..Default::default()
    }
}

/// Fjord Account sign-in. The deployment's `GET /api/auth/status` decides the
/// shape: an `oidc` deployment (production) runs the browser-based
/// Authorization Code + PKCE loopback flow; a `credentials` deployment runs the
/// email + password flow. Either way the resulting bearer is stored under the
/// platform URL's keychain slot.
#[cfg_attr(coverage_nightly, coverage(off))]
async fn login_fjord(args: LoginArgs) -> Result<()> {
    use crate::fjord::oidc::{self, AuthStrategy};
    use crate::fjord::{normalize_platform_url, DEFAULT_PLATFORM_URL};

    let platform_url = match args.platform_url.as_deref() {
        Some(p) => normalize_platform_url(p)?,
        None => DEFAULT_PLATFORM_URL.to_string(),
    };

    if crate::config::profiles::has_profiles(&Hosts::load()?, &platform_url) {
        return Err(anyhow!("profiled Fjord hosts require named login"));
    }
    // Pick the sign-in shape from the deployment. A probe failure is
    // non-fatal: fall back to the credentials flow, which still surfaces a
    // clear `StrategyMismatch` error if the deployment is actually OIDC.
    match oidc::probe_strategy(&platform_url).await {
        Ok(AuthStrategy::Oidc) => return login_fjord_oidc(args, platform_url, None).await,
        Ok(AuthStrategy::Mock) => {
            eprintln!(
                "note: this deployment reports no live Fjord Account sign-in (dev/pending mode); \
                 attempting credentials sign-in."
            );
        }
        Ok(AuthStrategy::Unknown(_)) => {
            eprintln!(
                "note: this deployment reports an unrecognized sign-in strategy; \
                 attempting credentials sign-in."
            );
        }
        Ok(AuthStrategy::Credentials) => {}
        Err(e) => {
            eprintln!("note: could not probe {platform_url} sign-in strategy ({e}); attempting credentials sign-in.");
        }
    }
    login_fjord_credentials(args, platform_url).await
}

/// OIDC sign-in via loopback PKCE, manual callback, or device authorization.
/// All three flows use the same persistence and profile publication path.
#[cfg_attr(coverage_nightly, coverage(off))]
pub(super) async fn login_fjord_oidc(
    args: LoginArgs,
    platform_url: String,
    account: Option<&str>,
) -> Result<()> {
    use crate::fjord::oidc;
    let client = oidc::client_id();
    let tokens = match choose_oidc_capture(args.device, args.manual, env_prefers_device_flow()) {
        OidcCapture::Device { auto } => {
            return login_device_flow(&args, platform_url, auto, account).await
        }
        OidcCapture::Manual => {
            let pkce = oidc::Pkce::generate()?;
            let (code, redirect) = acquire_code_manual(&platform_url, &client, &pkce)?;
            oidc::exchange_code(&platform_url, &client, &code, &redirect, &pkce.verifier).await?
        }
        OidcCapture::Loopback => {
            let pkce = oidc::Pkce::generate()?;
            let (code, redirect) = acquire_code_loopback(&platform_url, &client, &pkce).await?;
            oidc::exchange_code(&platform_url, &client, &code, &redirect, &pkce.verifier).await?
        }
    };
    persist_oidc_session(&args, platform_url, tokens, account).await
}

/// Which OIDC code-capture strategy `fj auth login --fjord` runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OidcCapture {
    /// Device Authorization Grant. `auto` is true when it was chosen for the
    /// user (headless / SSH) rather than requested with `--device`, so the CLI
    /// can explain why and how to override.
    Device { auto: bool },
    /// The `--manual` paste path.
    Manual,
    /// The default same-device loopback capture.
    Loopback,
}

/// Pick the OIDC capture strategy from the flags and the environment. Explicit
/// flags always win: `--device` and `--manual` conflict at the CLI layer, so at
/// most one is set. With neither, a headless / SSH session (no local browser to
/// open, no loopback the user can reach) auto-selects device flow; a normal
/// desktop keeps loopback. Pure so the precedence is unit-tested.
fn choose_oidc_capture(device_flag: bool, manual_flag: bool, headless: bool) -> OidcCapture {
    if device_flag {
        OidcCapture::Device { auto: false }
    } else if manual_flag {
        OidcCapture::Manual
    } else if headless {
        OidcCapture::Device { auto: true }
    } else {
        OidcCapture::Loopback
    }
}

/// True when the environment can't drive the same-device loopback flow: a
/// remote shell (`$SSH_CONNECTION` / `$SSH_TTY`), or a Unix session with no
/// display server. macOS and Windows always have a windowing system, so they
/// never auto-fall-back. `FJ_FORCE_LOOPBACK` opts out (for tests / odd setups
/// where a browser really is reachable).
#[cfg_attr(coverage_nightly, coverage(off))]
fn env_prefers_device_flow() -> bool {
    if std::env::var_os("FJ_FORCE_LOOPBACK").is_some() {
        return false;
    }
    if std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("SSH_TTY").is_some() {
        return true;
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let has_display = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
            || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        if !has_display {
            return true;
        }
    }
    false
}

/// Device Authorization Grant sign-in (RFC 8628): request a device+user code,
/// show the user where to approve it (code + link + QR), and poll until the
/// session lands. `auto` distinguishes an auto-selected run (headless / SSH)
/// from an explicit `--device` so the intro line can explain the choice.
#[cfg_attr(coverage_nightly, coverage(off))]
async fn login_device_flow(
    args: &LoginArgs,
    platform_url: String,
    auto: bool,
    account: Option<&str>,
) -> Result<()> {
    use crate::fjord::oidc;
    use std::time::{Duration, Instant};

    let client = oidc::client_id();
    let auth = oidc::request_device_authorization(&platform_url, &client, None)
        .await
        .context("starting device-flow sign-in")?;

    render_device_prompt(&platform_url, &auth, auto);

    let deadline = Instant::now() + Duration::from_secs(auth.expires_in);
    let interval = Duration::from_secs(auth.interval.max(1));
    let tokens = oidc::poll_for_device_token(
        &platform_url,
        &client,
        &auth.device_code,
        interval,
        deadline,
    )
    .await?;
    persist_oidc_session(args, platform_url, tokens, account).await
}

/// Print the branded device-flow instructions: the verification URL, the code
/// to enter, and a scannable QR of the complete link. Mirrors the `--manual`
/// copy style (numbered, dimmed guidance, brand arrow).
#[cfg_attr(coverage_nightly, coverage(off))]
fn render_device_prompt(
    platform_url: &str,
    auth: &crate::fjord::oidc::DeviceAuthorization,
    auto: bool,
) {
    use crate::fjord::oidc;

    println!(
        "{} Sign in to {} from any device {}",
        output::bold("→"),
        output::bold(platform_url),
        output::dim("(device flow)")
    );
    if auto {
        println!(
            "  {}",
            output::dim(
                "(no local browser detected; using the cross-device flow. Pass --device to force it, or set FJ_FORCE_LOOPBACK=1 for the loopback flow.)"
            )
        );
    }
    println!();
    println!(
        "  {} {}",
        output::dim("To sign in, open"),
        output::bold(&auth.verification_uri)
    );
    println!(
        "  {} {}",
        output::dim("on any device (phone, iPad, laptop) and enter code:"),
        output::bold(&auth.user_code)
    );
    println!();

    let link = auth.best_verification_link();
    if auth.verification_uri_complete.is_some() {
        println!(
            "  {}",
            output::dim("Or open this link directly (it fills in the code for you):")
        );
        println!("  {link}");
        println!();
    }

    match oidc::render_qr(link) {
        Some(qr) => {
            println!("{}", output::dim("  Scan to open on a phone or iPad:"));
            // The QR block is already spaced; indent each line to match the copy.
            for line in qr.lines() {
                println!("  {line}");
            }
        }
        None => {
            // Rendering failed (data too large): the URL above is the fallback.
        }
    }

    let minutes = auth.expires_in / 60;
    println!(
        "  {}",
        output::dim(&format!(
            "Waiting for you to approve the sign-in… (the code expires in about {minutes} min)"
        ))
    );
}
/// Build the `fjord_account` block a sign-in persists.
///
/// `hosts.upsert` replaces the whole host entry, so anything not carried over
/// here is lost. The instance selection is the one thing a sign-in has no
/// business resetting: re-login is the documented recovery from an expired
/// session, and dropping it means the very next command fails with "no default
/// Fjord instance selected". Kept pure so both sign-in flows share one answer.
fn fjord_account_for(platform_url: &str, auth_flow: &str, previous: Option<&Host>) -> FjordAccount {
    // An instance id is only meaningful to the platform that issued it, so a
    // previous entry under a different platform URL carries nothing forward.
    let kept = previous
        .filter(|host| matches!(host.auth_kind, AuthKind::FjordAccount))
        .and_then(|host| host.fjord_account.as_ref())
        .filter(|account| account.platform_url == platform_url);

    FjordAccount {
        platform_url: platform_url.to_string(),
        default_instance_id: kept.and_then(|a| a.default_instance_id.clone()),
        default_instance_display_name: kept.and_then(|a| a.default_instance_display_name.clone()),
        default_instance_slug: kept.and_then(|a| a.default_instance_slug.clone()),
        default_instance_public_url: kept.and_then(|a| a.default_instance_public_url.clone()),
        auth_flow: Some(auth_flow.to_string()),
    }
}

/// What re-validating the remembered instance against the platform concluded.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SelectionCheck {
    /// No instance was remembered: a first sign-in, or one never picked.
    NothingRemembered,
    /// Still on the account and ready. The user lands straight back on it.
    Restored { id: String, name: String },
    /// Gone, or present but not ready. The selection has been cleared.
    Stale {
        id: String,
        name: Option<String>,
        /// The state the platform reports, when the instance is still there.
        not_ready_state: Option<String>,
    },
    /// The remembered instance is the Commons and the Commons lookup did not
    /// answer, so nothing can be concluded. The selection is left alone.
    Unverified { id: String },
}

/// Re-validate the instance this host's own record remembers against a fresh
/// listing, and bring the record in line with the answer.
///
/// Present and ready: the cached name, slug, and URL are refreshed from the
/// platform and the selection stands. Missing or not ready: all four instance
/// fields are cleared, so the session is persisted with no instance and the
/// next command asks for one instead of routing to a forge that is not there.
///
/// One carve-out. The Commons lookup is best-effort, so when it did not answer
/// and the remembered instance is the Commons, its absence from the listing
/// proves nothing. Clearing it would make a Commons outage cost the user their
/// selection, which is exactly the coupling the best-effort rule forbids.
fn revalidate_selection(account: &mut FjordAccount, listing: &Listing) -> SelectionCheck {
    let Some(id) = account.default_instance_id.clone() else {
        return SelectionCheck::NothingRemembered;
    };
    let found = listing.selectable().into_iter().find(|i| i.id == id);
    if let Some(instance) = found.as_ref().filter(|i| i.is_ready()) {
        account.default_instance_display_name = Some(instance.display_name.clone());
        account.default_instance_slug = Some(instance.slug.clone());
        account.default_instance_public_url = instance.public_url.clone();
        return SelectionCheck::Restored {
            id,
            name: instance.display_name.clone(),
        };
    }
    let remembered_commons = account.default_instance_slug.as_deref() == Some("commons");
    if found.is_none()
        && remembered_commons
        && matches!(listing.commons, CommonsLookup::Unavailable)
    {
        return SelectionCheck::Unverified { id };
    }
    let name = account.default_instance_display_name.take();
    account.default_instance_id = None;
    account.default_instance_slug = None;
    account.default_instance_public_url = None;
    SelectionCheck::Stale {
        id,
        name,
        not_ready_state: found.and_then(|i| i.state),
    }
}

const PICK_INSTANCE_HINT: &str =
    "Next: `fj instances list` to see your Forgejo instances, then `fj instances use <id>`.";

/// The lines sign-in prints about the instance selection. For a stale
/// selection this is fj's picker: the instances that can be selected right
/// now, and the command that selects one. It never prompts, so a sign-in
/// driven without a TTY cannot hang on it.
fn selection_report(check: &SelectionCheck, listing: Option<&Listing>) -> Vec<String> {
    match check {
        SelectionCheck::NothingRemembered => vec![PICK_INSTANCE_HINT.to_string()],
        SelectionCheck::Restored { id, name } => {
            vec![format!("Using instance {name} ({id}), as before.")]
        }
        SelectionCheck::Unverified { id } => vec![format!(
            "Kept instance {id} selected, but could not confirm it just now. \
             `fj instances list` shows what is available."
        )],
        SelectionCheck::Stale {
            id,
            name,
            not_ready_state,
        } => {
            let label = match name.as_deref().filter(|n| !n.is_empty()) {
                Some(name) => format!("{name} ({id})"),
                None => id.clone(),
            };
            let why = match not_ready_state {
                Some(state) => format!("is not ready (state: {state})"),
                None => "is no longer on this account".to_string(),
            };
            let mut lines = vec![format!(
                "The previously selected instance {label} {why}, so no instance is selected now."
            )];
            let ready: Vec<_> = listing
                .map(|l| l.selectable())
                .unwrap_or_default()
                .into_iter()
                .filter(|i| i.is_ready())
                .collect();
            if ready.is_empty() {
                lines.push(
                    "No instance is ready to select yet. Check `fj instances list`.".to_string(),
                );
            } else {
                lines.push("Pick one with `fj instances use <id>`:".to_string());
                lines.extend(
                    ready
                        .iter()
                        .map(|i| format!("  {}  {}", i.id, i.display_name)),
                );
            }
            lines
        }
    }
}

/// Longest the post-sign-in instance check may take. The sign-in itself is
/// already stored by then; this only bounds how long the command lingers.
const REVALIDATE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// After a sign-in has been persisted, land the user back on the instance
/// this host remembered, if the platform still has it and it is ready.
///
/// Runs after the tokens and host entry are saved, never before: a slow or
/// failing platform call here must not be able to lose a completed sign-in.
/// If the listing cannot be fetched at all the remembered selection is kept,
/// unverified, and the user is told so. That is what fj did before this check
/// existed, and it is the safe side of not knowing.
///
/// The remembered instance is read from the record keyed by this platform URL
/// and nothing else. No other configured host is consulted.
#[cfg_attr(coverage_nightly, coverage(off))]
async fn restore_instance_after_login(platform_url: &str, bearer: &str) -> Result<()> {
    let remembered = Hosts::load()?
        .hosts
        .get(platform_url)
        .and_then(|host| host.fjord_account.as_ref())
        .and_then(|account| account.default_instance_id.clone());
    let Some(remembered) = remembered else {
        print_selection_report(&SelectionCheck::NothingRemembered, None);
        return Ok(());
    };

    let fetched = tokio::time::timeout(
        REVALIDATE_TIMEOUT,
        instances::fetch_listing_once(platform_url, bearer),
    )
    .await;
    let listing = match fetched {
        Ok(Ok(listing)) => listing,
        Ok(Err(e)) => {
            eprintln!(
                "  {}",
                output::dim(&format!(
                    "note: could not check that instance {remembered} is still available ({e}); \
                     keeping it selected. `fj instances list` shows what is available."
                ))
            );
            return Ok(());
        }
        Err(_) => {
            eprintln!(
                "  {}",
                output::dim(&format!(
                    "note: the platform took too long to list instances, so instance \
                     {remembered} was not re-checked; keeping it selected."
                ))
            );
            return Ok(());
        }
    };

    // Reloaded rather than reused: the fetch above can take seconds, and this
    // write must not undo a change another fj process made meanwhile.
    let mut hosts = Hosts::load()?;
    let Some(account) = hosts
        .hosts
        .get_mut(platform_url)
        .and_then(|host| host.fjord_account.as_mut())
    else {
        return Ok(());
    };
    let before = (
        account.default_instance_id.clone(),
        account.default_instance_display_name.clone(),
        account.default_instance_slug.clone(),
        account.default_instance_public_url.clone(),
    );
    let check = revalidate_selection(account, &listing);
    let after = (
        account.default_instance_id.clone(),
        account.default_instance_display_name.clone(),
        account.default_instance_slug.clone(),
        account.default_instance_public_url.clone(),
    );
    if before != after {
        hosts.save()?;
    }
    print_selection_report(&check, Some(&listing));
    Ok(())
}

/// The instance step of a Fjord Account sign-in. By the time this runs the
/// sign-in is stored, so nothing here may turn it into a failed command: an
/// error is reported as a note and the login still succeeds.
#[cfg_attr(coverage_nightly, coverage(off))]
async fn finish_fjord_login(platform_url: &str, bearer: &str) {
    if let Err(e) = restore_instance_after_login(platform_url, bearer).await {
        eprintln!(
            "  {}",
            output::dim(&format!(
                "note: signed in, but could not check the selected instance ({e}). \
                 `fj instances list` shows what is available."
            ))
        );
    }
}

#[cfg_attr(coverage_nightly, coverage(off))]
fn print_selection_report(check: &SelectionCheck, listing: Option<&Listing>) {
    let lines = selection_report(check, listing);
    let stale = matches!(check, SelectionCheck::Stale { .. });
    for (index, line) in lines.iter().enumerate() {
        if stale && index == 0 {
            println!("{} {line}", output::bold("!"));
        } else {
            println!("  {}", output::dim(line));
        }
    }
}

/// Default (same-device) code capture: bind the loopback listener, open the
/// browser to the authorize URL, and wait for the redirect. Returns the
/// captured `code` and the exact `redirect_uri` the listener bound (needed
/// verbatim at token exchange).
#[cfg_attr(coverage_nightly, coverage(off))]
async fn acquire_code_loopback(
    platform_url: &str,
    client: &str,
    pkce: &crate::fjord::oidc::Pkce,
) -> Result<(String, String)> {
    use crate::cli::web;
    use crate::fjord::oidc;

    let server = oidc::LoopbackServer::bind()?;
    let redirect_uri = server.redirect_uri.clone();
    let authorize_url = oidc::build_authorize_url(platform_url, client, &redirect_uri, pkce);

    println!(
        "{} Opening your browser to sign in to {}",
        output::bold("→"),
        output::bold(platform_url)
    );
    println!(
        "  {}",
        output::dim("If it doesn't open, copy this URL into your browser:")
    );
    println!("  {authorize_url}");
    // A failed opener (headless box, no `open`/`xdg-open`) isn't fatal: the URL
    // is printed above, so the user can paste it and the loopback still catches
    // the redirect. (If the browser is on another device entirely, use
    // `--manual`.)
    if let Err(e) = web::open(&authorize_url) {
        eprintln!(
            "  {}",
            output::dim(&format!("(couldn't launch a browser automatically: {e})"))
        );
    }
    println!("  {}", output::dim("Waiting for the sign-in to complete…"));

    let code = server.wait_for_code(pkce.state.clone()).await?;
    Ok((code, redirect_uri))
}

/// Manual (`--manual`) code capture for a browser on a different device. Binds
/// no listener: prints the authorize URL, then reads the redirected URL (or
/// bare code) the user pastes back and validates the returned `state` (when the
/// paste carried one) against the value we generated. Returns the `code` and
/// the fixed registered `redirect_uri` — which must match what the token
/// exchange sends.
#[cfg_attr(coverage_nightly, coverage(off))]
fn acquire_code_manual(
    platform_url: &str,
    client: &str,
    pkce: &crate::fjord::oidc::Pkce,
) -> Result<(String, String)> {
    use crate::fjord::oidc;

    let redirect_uri = oidc::default_redirect_uri();
    let authorize_url = oidc::build_authorize_url(platform_url, client, &redirect_uri, pkce);

    println!(
        "{} Sign in to {} from any device {}",
        output::bold("→"),
        output::bold(platform_url),
        output::dim("(manual mode)")
    );
    println!();
    println!(
        "  {} {}",
        output::bold("1."),
        output::dim("Open this URL in a browser on any device (phone, iPad, laptop):")
    );
    println!("     {authorize_url}");
    println!();
    println!(
        "  {} {}",
        output::bold("2."),
        output::dim("Sign in. Your browser will try to reach a 127.0.0.1 address and show")
    );
    println!(
        "     {}",
        output::dim("a \"can't connect\" / \"page not found\" error — that is expected.")
    );
    println!();
    println!(
        "  {} {}",
        output::bold("3."),
        output::dim("Copy the full address from the browser's address bar — it looks like")
    );
    println!(
        "     {}",
        output::dim("http://127.0.0.1:47017/callback?code=…&state=… — and paste it below.")
    );
    println!();

    let pasted = prompt_line("Paste the redirected URL (or just the code): ")?;
    let parsed = oidc::parse_pasted_callback(&pasted)?;
    parsed.check_state(&pkce.state)?;

    Ok((parsed.code, redirect_uri))
}

/// Persist a completed OIDC sign-in: store the access + refresh tokens, upsert
/// the Fjord-Account host entry, and print the success line. Shared by the
/// loopback and manual paths.
#[cfg_attr(coverage_nightly, coverage(off))]
async fn persist_oidc_session(
    args: &LoginArgs,
    platform_url: String,
    tokens: crate::fjord::oidc::TokenResponse,
    account: Option<&str>,
) -> Result<()> {
    use crate::fjord::oidc;

    if let Some(account) = account {
        return crate::config::fjord_profiles::login(
            &platform_url,
            account,
            &tokens,
            &args.git_protocol,
        )
        .await;
    }
    if tokens.refresh_token.is_none() {
        eprintln!(
            "{}",
            output::dim(
                "note: the provider returned no refresh token; you'll re-run `fj auth login --fjord` when the session expires."
            )
        );
    }
    let user_email = oidc::bearer_email(&tokens.access_token);

    let mut hosts = Hosts::load()?;
    let host_entry = Host {
        user: user_email.clone(),
        git_protocol: args.git_protocol.clone(),
        web_url: None,
        api_base_path: None,
        auth_kind: AuthKind::FjordAccount,
        fjord_account: Some(fjord_account_for(
            &platform_url,
            "oidc",
            hosts.hosts.get(&platform_url),
        )),
        ..Default::default()
    };
    hosts.upsert(&platform_url, host_entry);
    hosts.save()?;
    let storage = oidc::store_tokens(&platform_url, &tokens)?;
    print_file_store_notice(&storage);

    println!(
        "{} Signed in to {}{}",
        output::bold("✓"),
        output::bold(&platform_url),
        match user_email.as_deref() {
            Some(e) => format!(" as {}", output::bold(e)),
            None => String::new(),
        }
    );
    finish_fjord_login(&platform_url, &tokens.access_token).await;
    Ok(())
}

/// Fjord Account sign-in: email + password (+ TOTP if Paragon asks). The
/// resulting bearer is stored under the platform URL's keychain slot so it
/// doesn't collide with any PAT for the same DNS host (which can't happen
/// in practice, but the keychain key is namespaced anyway).
#[cfg_attr(coverage_nightly, coverage(off))]
async fn login_fjord_credentials(args: LoginArgs, platform_url: String) -> Result<()> {
    use crate::fjord::{sign_in, SignInRequest, SignInResponse};

    let email = prompt_email()?;
    let password = Password::new()
        .with_prompt(format!("Password for {email}"))
        .interact()
        .context("reading password")?;

    // Up to one TOTP / recovery round-trip on top of the password call.
    // We re-submit password + code together; the server chains
    // /auth/2fa/totp/login internally so we don't need to track the
    // challenge token client-side.
    let first = sign_in(
        &platform_url,
        &SignInRequest {
            email: &email,
            password: &password,
            totp_code: None,
            recovery_code: None,
        },
    )
    .await?;
    let success = match first {
        SignInResponse::Success { .. } => first,
        SignInResponse::TotpRequired { message, .. } => {
            if let Some(m) = message.as_deref() {
                if !m.is_empty() {
                    eprintln!("{m}");
                }
            }
            let (totp, recovery) = match prompt_totp_or_recovery()? {
                TotpInput::Totp(c) => (Some(c), None),
                TotpInput::Recovery(c) => (None, Some(c)),
            };
            let second = sign_in(
                &platform_url,
                &SignInRequest {
                    email: &email,
                    password: &password,
                    totp_code: totp.as_deref(),
                    recovery_code: recovery.as_deref(),
                },
            )
            .await?;
            settle_outcome(second)?
        }
        other => settle_outcome(other)?,
    };

    let (access_token, user_email) = match success {
        SignInResponse::Success {
            access_token, user, ..
        } => (access_token, user.email.unwrap_or_else(|| email.clone())),
        _ => unreachable!("settle_outcome only returns Success or errors"),
    };

    // Persist: host entry keyed by platform URL, auth_kind=fjord_account,
    // bearer under the namespaced keychain slot.
    let mut hosts = Hosts::load()?;
    let host_entry = Host {
        user: Some(user_email.clone()),
        git_protocol: args.git_protocol.clone(),
        web_url: None,
        api_base_path: None,
        auth_kind: AuthKind::FjordAccount,
        fjord_account: Some(fjord_account_for(
            &platform_url,
            "credentials",
            hosts.hosts.get(&platform_url),
        )),
        ..Default::default()
    };
    hosts.upsert(&platform_url, host_entry);
    hosts.save()?;
    let storage = token_store::store_fjord_bearer(&platform_url, &access_token)?;
    print_file_store_notice(&storage);

    println!(
        "{} Signed in to {} as {}",
        output::bold("✓"),
        output::bold(&platform_url),
        output::bold(&user_email),
    );
    finish_fjord_login(&platform_url, &access_token).await;
    Ok(())
}

#[cfg_attr(coverage_nightly, coverage(off))]
fn print_file_store_notice(storage: &token_store::TokenStoreLocation) {
    if let token_store::TokenStoreLocation::File(path) = storage {
        println!(
            "{} Keychain unavailable; stored token in {}",
            output::bold("!"),
            path.display()
        );
    }
}

enum TotpInput {
    Totp(String),
    Recovery(String),
}

#[cfg_attr(coverage_nightly, coverage(off))]
fn prompt_totp_or_recovery() -> Result<TotpInput> {
    use std::io::{stderr, stdin, Write};
    eprint!("TOTP code (or `r` to use a recovery code): ");
    stderr().flush().ok();
    let mut buf = String::new();
    stdin().read_line(&mut buf).context("reading TOTP code")?;
    let trimmed = buf.trim();
    if trimmed.eq_ignore_ascii_case("r") {
        let r = Password::new()
            .with_prompt("Recovery code")
            .interact()
            .context("reading recovery code")?;
        Ok(TotpInput::Recovery(r))
    } else if trimmed.is_empty() {
        Err(anyhow!("TOTP code is required"))
    } else {
        Ok(TotpInput::Totp(trimmed.to_string()))
    }
}

#[cfg_attr(coverage_nightly, coverage(off))]
fn prompt_email() -> Result<String> {
    use std::io::{stderr, stdin, Write};
    eprint!("Fjord Account email: ");
    stderr().flush().ok();
    let mut buf = String::new();
    stdin().read_line(&mut buf).context("reading email")?;
    let trimmed = buf.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("email is required"));
    }
    Ok(trimmed.to_string())
}

/// Read one line from stdin after printing `prompt` to stderr. Used by
/// `--manual` sign-in to read the pasted callback URL / code. Not masked: a
/// single-use authorization code isn't a long-lived secret, and the user is
/// pasting a URL they need to see.
#[cfg_attr(coverage_nightly, coverage(off))]
fn prompt_line(prompt: &str) -> Result<String> {
    use std::io::{stderr, stdin, Write};
    eprint!("{prompt}");
    stderr().flush().ok();
    let mut buf = String::new();
    stdin()
        .read_line(&mut buf)
        .context("reading the pasted sign-in callback")?;
    Ok(buf)
}

/// Map a non-Success outcome to an `Err` with a user-readable explanation.
/// Success passes through verbatim so the caller can keep unwrapping fields.
#[cfg_attr(coverage_nightly, coverage(off))]
fn settle_outcome(o: crate::fjord::SignInResponse) -> Result<crate::fjord::SignInResponse> {
    use crate::fjord::SignInResponse as R;
    match o {
        R::Success { .. } => Ok(o),
        R::TotpRequired { .. } => Err(anyhow!(
            "Fjord Account still needs a TOTP code; re-run `fj auth login --fjord`."
        )),
        R::WebauthnRequired { .. } => Err(anyhow!(
            "this account uses a security key; sign-in via key is not yet supported in fj. \
             Use TOTP or a recovery code."
        )),
        R::MfaSetupRequired { message, .. } => Err(anyhow!(
            "MFA enrollment is required before this account can sign in via fj. \
             Enroll a TOTP factor through the web UI first. ({})",
            message.unwrap_or_default()
        )),
        R::Locked {
            retry_after_seconds,
            message,
        } => Err(anyhow!(
            "Fjord Account is rate-limited (retry in {retry_after_seconds}s): {message}"
        )),
        R::InvalidCredentials { message } => Err(anyhow!("sign-in failed: {message}")),
        R::Misconfigured { message } => Err(anyhow!("fjord-platform is misconfigured: {message}")),
        R::UpstreamError { message, .. } => {
            Err(anyhow!("fjord-platform upstream error: {message}"))
        }
        R::StrategyMismatch { message } => Err(anyhow!(
            "this Fjord deployment signs in with single sign-on, which fj can't drive yet.\n\
             Sign in to your Forgejo directly with a personal access token instead:\n  \
             fj auth login --host <your-forgejo-host> --token <token>\n\
             Create the token in your Forgejo settings under Applications. ({message})"
        )),
    }
}

#[cfg_attr(coverage_nightly, coverage(off))]
pub(super) fn read_token(args: &LoginArgs) -> Result<String> {
    if args.with_token {
        use std::io::Read;
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        return Ok(buf.trim().to_string());
    }
    if let Some(t) = &args.token {
        eprintln!(
            "warning: passing --token on the command line exposes it in shell history and `ps`; prefer `--with-token` (stdin) or the interactive prompt"
        );
        return Ok(t.clone());
    }
    if let Some(t) = token_store::env_token() {
        return Ok(t);
    }
    let t = Password::new()
        .with_prompt("Paste a Forgejo access token")
        .interact()
        .context("reading token")?;
    Ok(t)
}

#[cfg_attr(coverage_nightly, coverage(off))]
fn prompt_hostname() -> Result<String> {
    eprint!("Hostname or URL (e.g. rasterhub.com or http://localhost:3000): ");
    use std::io::{stderr, stdin, Write};
    stderr().flush().ok();
    let mut buf = String::new();
    stdin().read_line(&mut buf).context("reading hostname")?;
    Ok(buf)
}

#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn normalize_pat_host(raw: &str) -> Result<(String, Option<String>)> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(anyhow!("hostname is required"));
    }

    let parse_candidate = if trimmed.contains("://") {
        Some(trimmed.to_string())
    } else if trimmed.contains('/') {
        Some(format!("https://{trimmed}"))
    } else {
        None
    };

    let Some(candidate) = parse_candidate else {
        // Bare host (no scheme, no path), e.g. `rasterhub.com` or
        // `localhost:3000`. Validate it through the same keystone check
        // `setup-git` uses, so a malformed or '-'-leading host can never be
        // stored as a host key and later interpolated into the credential
        // helper. (The URL branches below already go through `url::Url`.)
        super::auth_setup_git::validate_hostname(trimmed)?;
        return crate::git::remote::authority(trimmed)
            .map(|key| (key, None))
            .ok_or_else(|| anyhow!("invalid host authority"));
    };

    let parsed =
        url::Url::parse(&candidate).with_context(|| format!("invalid Forgejo host URL '{raw}'"))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(anyhow!(
                "Forgejo host URL must be http or https, got '{other}'"
            ))
        }
    }
    let mut key = crate::git::remote::authority(parsed.as_str())
        .ok_or_else(|| anyhow!("Forgejo host URL has no host"))?;
    let path = parsed.path().trim_end_matches('/');
    if !path.is_empty() && path != "/" {
        key.push_str(path);
    }
    let mut web = parsed;
    web.set_query(None);
    web.set_fragment(None);
    let normalized = web.as_str().trim_end_matches('/').to_string();
    Ok((key, Some(normalized)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login_args() -> LoginArgs {
        LoginArgs {
            host: None,
            token: None,
            with_token: false,
            git_protocol: "https".into(),
            fjord: false,
            manual: false,
            device: false,
            platform_url: None,
        }
    }

    fn signed_in_host(instance: Option<&str>) -> Host {
        Host {
            user: Some("stephen@example.com".into()),
            git_protocol: "https".into(),
            web_url: None,
            api_base_path: None,
            auth_kind: AuthKind::FjordAccount,
            fjord_account: Some(FjordAccount {
                platform_url: "https://fjord.sh".into(),
                default_instance_id: instance.map(str::to_string),
                default_instance_display_name: instance.map(|_| "rasterhub.com".to_string()),
                default_instance_slug: instance.map(|_| "rasterhub-com".to_string()),
                default_instance_public_url: instance.map(|_| "https://rasterhub.com".to_string()),
                auth_flow: Some("oidc".into()),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn pat_login_keeps_existing_url_for_persistence() {
        let existing = Host {
            web_url: Some("https://forge.example".into()),
            ..Default::default()
        };
        let (stored, probe) = pat_login_hosts(
            Some(&existing),
            "https".into(),
            Some("http://forge.example".into()),
        );
        assert_eq!(stored.web_url.as_deref(), Some("https://forge.example"));
        assert_eq!(probe.web_url.as_deref(), Some("http://forge.example"));
    }

    #[test]
    fn pat_login_keeps_an_existing_proxy_config() {
        use crate::config::hosts::ProxyConfig;
        let existing = Host {
            proxy: Some(ProxyConfig {
                username: "gate".into(),
                pat_transport: Default::default(),
            }),
            flavor: Some("gitea".into()),
            ..Default::default()
        };
        let entry = pat_host_entry(Some(&existing), Some("alice".into()), "ssh".into(), None);
        assert_eq!(entry.proxy, existing.proxy);
        assert_eq!(entry.git_protocol, "ssh");
        // The flavor is re-probed on every login, never carried over.
        assert_eq!(entry.flavor, None);
    }

    #[test]
    fn pat_login_does_not_inherit_from_a_fjord_entry() {
        let entry = pat_host_entry(
            Some(&signed_in_host(Some("819eadfe"))),
            None,
            "https".into(),
            None,
        );
        assert_eq!(entry.auth_kind, AuthKind::Pat);
        assert!(entry.fjord_account.is_none());
        assert!(entry.proxy.is_none());
    }

    #[test]
    fn signing_in_again_keeps_the_instance_already_selected() {
        let previous = signed_in_host(Some("819eadfe"));

        let account = fjord_account_for("https://fjord.sh", "oidc", Some(&previous));

        // Re-login is the documented recovery from an expired session. Losing
        // the selection here means the next command fails with "no default
        // Fjord instance selected" straight after a successful sign-in.
        assert_eq!(account.default_instance_id.as_deref(), Some("819eadfe"));
        assert_eq!(
            account.default_instance_public_url.as_deref(),
            Some("https://rasterhub.com")
        );
        assert_eq!(account.auth_flow.as_deref(), Some("oidc"));
    }

    #[test]
    fn a_first_sign_in_has_no_instance_to_keep() {
        let account = fjord_account_for("https://fjord.sh", "credentials", None);

        assert_eq!(account.default_instance_id, None);
        assert_eq!(account.platform_url, "https://fjord.sh");
        assert_eq!(account.auth_flow.as_deref(), Some("credentials"));
    }

    #[test]
    fn signing_in_to_a_different_platform_does_not_inherit_its_instance() {
        let previous = signed_in_host(Some("819eadfe"));

        // The host entry is keyed by platform URL, but a stale or hand-edited
        // config can disagree. An instance id is only meaningful to the
        // platform that issued it.
        let account = fjord_account_for("https://other.example", "oidc", Some(&previous));

        assert_eq!(account.default_instance_id, None);
    }

    #[test]
    fn a_pat_host_at_the_same_key_carries_no_instance_to_keep() {
        let previous = Host {
            auth_kind: AuthKind::Pat,
            fjord_account: None,
            ..signed_in_host(Some("819eadfe"))
        };

        let account = fjord_account_for("https://fjord.sh", "oidc", Some(&previous));

        assert_eq!(account.default_instance_id, None);
    }

    struct EnvRestore {
        key: &'static str,
        old: Option<std::ffi::OsString>,
    }

    impl EnvRestore {
        fn set(key: &'static str, value: &str) -> Self {
            let old = std::env::var_os(key);
            std::env::set_var(key, value);
            Self { key, old }
        }
    }

    impl Drop for EnvRestore {
        fn drop(&mut self) {
            match &self.old {
                Some(value) => std::env::set_var(self.key, value),
                None => std::env::remove_var(self.key),
            }
        }
    }

    #[test]
    fn fjord_mode_wins_over_generic_env_token() {
        let _token = EnvRestore::set("FJ_TOKEN", "env-token");
        let mut args = login_args();
        args.fjord = true;

        assert_eq!(resolve_login_mode(&args, false), LoginMode::Fjord);

        let args = login_args();
        assert_eq!(resolve_login_mode(&args, false), LoginMode::Pat);
    }

    #[test]
    fn choose_oidc_capture_precedence() {
        // Explicit --device always wins (even on a normal desktop), and is not
        // marked auto.
        assert_eq!(
            choose_oidc_capture(true, false, false),
            OidcCapture::Device { auto: false }
        );
        // Explicit --device still wins if the env also looks headless.
        assert_eq!(
            choose_oidc_capture(true, false, true),
            OidcCapture::Device { auto: false }
        );
        // Explicit --manual is honored when device isn't requested.
        assert_eq!(choose_oidc_capture(false, true, false), OidcCapture::Manual);
        assert_eq!(choose_oidc_capture(false, true, true), OidcCapture::Manual);
        // No flags on a headless / SSH session: auto-select device flow.
        assert_eq!(
            choose_oidc_capture(false, false, true),
            OidcCapture::Device { auto: true }
        );
        // No flags on a normal desktop: keep the same-device loopback default.
        assert_eq!(
            choose_oidc_capture(false, false, false),
            OidcCapture::Loopback
        );
    }

    use crate::fjord::{CommonsInfo, CommonsMembership, ForgeInstance};

    fn forge(id: &str, name: &str, state: Option<&str>) -> ForgeInstance {
        ForgeInstance {
            id: id.into(),
            display_name: name.into(),
            slug: name.to_lowercase(),
            region: None,
            plan: None,
            state: state.map(str::to_string),
            public_url: Some(format!("https://{id}.example")),
            created_at: None,
        }
    }

    fn listing(instances: Vec<ForgeInstance>, commons: CommonsLookup) -> Listing {
        Listing { instances, commons }
    }

    fn remembered(id: &str) -> FjordAccount {
        signed_in_host(Some(id)).fjord_account.unwrap()
    }

    fn joined_commons(gateway_forge_id: Option<&str>) -> CommonsInfo {
        CommonsInfo {
            url: "https://commons.example".into(),
            name: "The Commons".into(),
            member_count: None,
            gateway_forge_id: gateway_forge_id.map(str::to_string),
            membership: CommonsMembership {
                joined: true,
                namespace: None,
                org_slug: None,
            },
        }
    }

    fn assert_cleared(account: &FjordAccount) {
        assert_eq!(account.default_instance_id, None);
        assert_eq!(account.default_instance_display_name, None);
        assert_eq!(account.default_instance_slug, None);
        assert_eq!(account.default_instance_public_url, None);
        // Clearing the selection is not signing out: the account stays.
        assert_eq!(account.platform_url, "https://fjord.sh");
        assert_eq!(account.auth_flow.as_deref(), Some("oidc"));
    }

    #[test]
    fn revalidation_restores_an_instance_that_is_still_ready() {
        let mut account = remembered("inst_a");
        let fresh = listing(
            vec![
                forge("inst_b", "Other", Some("ready")),
                forge("inst_a", "Renamed", Some("ready")),
            ],
            CommonsLookup::Absent,
        );
        let check = revalidate_selection(&mut account, &fresh);
        assert_eq!(
            check,
            SelectionCheck::Restored {
                id: "inst_a".into(),
                name: "Renamed".into()
            }
        );
        assert_eq!(account.default_instance_id.as_deref(), Some("inst_a"));
        // The cached fields follow the platform, not the stale local copy.
        assert_eq!(
            account.default_instance_display_name.as_deref(),
            Some("Renamed")
        );
        assert_eq!(account.default_instance_slug.as_deref(), Some("renamed"));
        assert_eq!(
            account.default_instance_public_url.as_deref(),
            Some("https://inst_a.example")
        );
        assert_eq!(
            selection_report(&check, Some(&fresh)),
            vec!["Using instance Renamed (inst_a), as before.".to_string()]
        );
    }

    #[test]
    fn revalidation_treats_a_missing_state_as_ready() {
        let mut account = remembered("inst_a");
        let fresh = listing(vec![forge("inst_a", "A", None)], CommonsLookup::Absent);
        assert!(matches!(
            revalidate_selection(&mut account, &fresh),
            SelectionCheck::Restored { .. }
        ));
    }

    #[test]
    fn revalidation_clears_an_instance_that_is_gone() {
        let mut account = remembered("inst_gone");
        let fresh = listing(
            vec![
                forge("inst_b", "Other", Some("ready")),
                forge("inst_c", "Building", Some("provisioning")),
            ],
            CommonsLookup::Absent,
        );
        let check = revalidate_selection(&mut account, &fresh);
        assert_eq!(
            check,
            SelectionCheck::Stale {
                id: "inst_gone".into(),
                name: Some("rasterhub.com".into()),
                not_ready_state: None,
            }
        );
        assert_cleared(&account);
        // The picker offers only what can actually be selected.
        assert_eq!(
            selection_report(&check, Some(&fresh)),
            vec![
                "The previously selected instance rasterhub.com (inst_gone) is no longer on \
                 this account, so no instance is selected now."
                    .to_string(),
                "Pick one with `fj instances use <id>`:".to_string(),
                "  inst_b  Other".to_string(),
            ]
        );
    }

    #[test]
    fn revalidation_clears_an_instance_that_is_present_but_not_ready() {
        let mut account = remembered("inst_a");
        let fresh = listing(
            vec![forge("inst_a", "A", Some("suspended"))],
            CommonsLookup::Absent,
        );
        let check = revalidate_selection(&mut account, &fresh);
        assert_eq!(
            check,
            SelectionCheck::Stale {
                id: "inst_a".into(),
                name: Some("rasterhub.com".into()),
                not_ready_state: Some("suspended".into()),
            }
        );
        assert_cleared(&account);
        let lines = selection_report(&check, Some(&fresh));
        assert!(lines[0].contains("is not ready (state: suspended)"));
        assert_eq!(
            lines[1],
            "No instance is ready to select yet. Check `fj instances list`."
        );
    }

    #[test]
    fn revalidation_with_nothing_remembered_changes_nothing() {
        let mut account = signed_in_host(None).fjord_account.unwrap();
        let fresh = listing(
            vec![forge("inst_a", "A", Some("ready"))],
            CommonsLookup::Absent,
        );
        let check = revalidate_selection(&mut account, &fresh);
        assert_eq!(check, SelectionCheck::NothingRemembered);
        // Nothing is auto-selected on the user's behalf.
        assert_eq!(account.default_instance_id, None);
        assert_eq!(
            selection_report(&check, Some(&fresh)),
            vec![PICK_INSTANCE_HINT.to_string()]
        );
    }

    #[test]
    fn revalidation_restores_a_remembered_routable_commons() {
        let mut account = remembered("gw_commons");
        account.default_instance_slug = Some("commons".into());
        let fresh = listing(
            vec![],
            CommonsLookup::Found(joined_commons(Some("gw_commons"))),
        );
        assert_eq!(
            revalidate_selection(&mut account, &fresh),
            SelectionCheck::Restored {
                id: "gw_commons".into(),
                name: "The Commons".into()
            }
        );
    }

    #[test]
    fn a_commons_outage_does_not_cost_the_remembered_commons_selection() {
        let mut account = remembered("gw_commons");
        account.default_instance_slug = Some("commons".into());
        let fresh = listing(
            vec![forge("inst_a", "A", Some("ready"))],
            CommonsLookup::Unavailable,
        );
        let check = revalidate_selection(&mut account, &fresh);
        assert_eq!(
            check,
            SelectionCheck::Unverified {
                id: "gw_commons".into()
            }
        );
        assert_eq!(account.default_instance_id.as_deref(), Some("gw_commons"));
        assert_eq!(account.default_instance_slug.as_deref(), Some("commons"));
    }

    #[test]
    fn a_commons_outage_does_not_shield_an_ordinary_missing_instance() {
        let mut account = remembered("inst_gone");
        let fresh = listing(vec![], CommonsLookup::Unavailable);
        assert!(matches!(
            revalidate_selection(&mut account, &fresh),
            SelectionCheck::Stale { .. }
        ));
        assert_cleared(&account);
    }

    #[test]
    fn a_remembered_commons_that_stopped_being_routable_is_cleared() {
        // The lookup answered, and the Commons is now browser-only (or left):
        // that is a real answer, so the selection goes.
        for commons in [
            CommonsLookup::Found(joined_commons(None)),
            CommonsLookup::Absent,
        ] {
            let mut account = remembered("gw_commons");
            account.default_instance_slug = Some("commons".into());
            let fresh = listing(vec![], commons);
            assert!(matches!(
                revalidate_selection(&mut account, &fresh),
                SelectionCheck::Stale { .. }
            ));
            assert_cleared(&account);
        }
    }

    #[test]
    fn stale_report_without_a_cached_name_falls_back_to_the_id() {
        let check = SelectionCheck::Stale {
            id: "inst_x".into(),
            name: None,
            not_ready_state: None,
        };
        let lines = selection_report(&check, None);
        assert!(lines[0].starts_with("The previously selected instance inst_x is no longer"));
    }

    #[test]
    fn revalidation_reads_only_the_account_it_is_given() {
        // Two Fjord hosts, each remembering its own instance. Re-validating
        // one against its listing must not read or write the other.
        let mut ours = remembered("inst_ours");
        let theirs = remembered("inst_theirs");
        let fresh = listing(
            vec![forge("inst_theirs", "Theirs", Some("ready"))],
            CommonsLookup::Absent,
        );
        // `inst_theirs` being on the listing is no reason to adopt it.
        assert!(matches!(
            revalidate_selection(&mut ours, &fresh),
            SelectionCheck::Stale { .. }
        ));
        assert_cleared(&ours);
        assert_eq!(theirs.default_instance_id.as_deref(), Some("inst_theirs"));
    }
}

#[cfg(test)]
#[path = "auth_authority_tests.rs"]
mod authority_tests;
