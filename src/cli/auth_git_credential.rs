use anyhow::{anyhow, Result};
use clap::{Args as ClapArgs, ValueEnum};
use std::io::{BufRead, IsTerminal};
use url::Url;

#[derive(Debug, ClapArgs)]
pub struct Args {
    #[arg(long)]
    pub host: String,
    pub operation: Operation,
}

#[derive(Debug, Clone, ValueEnum)]
pub enum Operation {
    Get,
    Store,
    Erase,
}

#[derive(Debug, PartialEq)]
enum Decision {
    Ignore,
    Instance(String),
    Upgrade,
    Answer,
}

fn decide(input: &[String], selected: Option<&str>, platform: &str) -> Decision {
    let Ok(scope) = super::auth_gateway_setup::scope(platform) else {
        return Decision::Ignore;
    };
    let Ok(base) = Url::parse(&scope) else {
        return Decision::Ignore;
    };
    let mut protocol = None;
    let mut host = None;
    let mut path = None;
    let mut capability = false;
    for line in input {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key {
            "protocol" if protocol.replace(value).is_some() => return Decision::Ignore,
            "host" if host.replace(value).is_some() => return Decision::Ignore,
            "path" if path.replace(value).is_some() => return Decision::Ignore,
            "capability[]" if value == "authtype" => capability = true,
            _ => {}
        }
    }
    if protocol != Some("https") {
        return Decision::Ignore;
    }
    let Some(host) = host else {
        return Decision::Ignore;
    };
    let Ok(origin) = Url::parse(&format!("https://{host}/")) else {
        return Decision::Ignore;
    };
    if origin.host() != base.host()
        || origin.port_or_known_default() != base.port_or_known_default()
        || !origin.username().is_empty()
        || origin.password().is_some()
        || origin.path() != "/"
        || origin.query().is_some()
        || origin.fragment().is_some()
    {
        return Decision::Ignore;
    }
    let Some(path) = path else {
        return Decision::Ignore;
    };
    let prefix = format!(
        "{}/",
        base.path().trim_start_matches('/').trim_end_matches('/')
    );
    let Some(rest) = path.strip_prefix(&prefix) else {
        return Decision::Ignore;
    };
    if rest.split('/').any(|segment| {
        segment == "."
            || segment == ".."
            || segment
                .chars()
                .any(|c| c.is_control() || matches!(c, '%' | '?' | '#' | '\\'))
    }) {
        return Decision::Ignore;
    }
    let mut parts = rest.split('/');
    let (Some(instance), Some(owner), Some(repo)) = (parts.next(), parts.next(), parts.next())
    else {
        return Decision::Ignore;
    };
    if instance.is_empty() || owner.is_empty() || repo.is_empty() || repo == ".git" {
        return Decision::Ignore;
    }
    if selected != Some(instance) {
        return Decision::Instance(instance.to_string());
    }
    if !capability {
        return Decision::Upgrade;
    }
    Decision::Answer
}

pub async fn run(args: Args) -> Result<()> {
    let mut lines = Vec::new();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        if line.is_empty() {
            break;
        }
        lines.push(line);
    }
    if !matches!(args.operation, Operation::Get) {
        return Ok(());
    }
    if std::io::stdout().is_terminal() {
        return Err(anyhow!("refusing to write credentials to a terminal"));
    }
    let hosts = crate::config::hosts::Hosts::load()?;
    let name = hosts.resolve_host(Some(&args.host))?;
    let cfg = hosts
        .hosts
        .get(name)
        .ok_or_else(|| anyhow!("host not configured"))?;
    if cfg.auth_kind != crate::config::hosts::AuthKind::FjordAccount {
        return Err(anyhow!("host is not a Fjord Account"));
    }
    let fa = cfg
        .fjord_account
        .as_ref()
        .ok_or_else(|| anyhow!("missing Fjord Account configuration"))?;
    let decision = decide(&lines, fa.default_instance_id.as_deref(), &fa.platform_url);
    if let Some((output, advice)) = refusal(&decision) {
        print!("{output}");
        if !advice.is_empty() {
            eprintln!("{advice}");
        }
        return Ok(());
    }
    let token = async {
        let client = crate::client::Client::connect_with(&hosts, Some(name))?;
        crate::api::user::current(&client).await?;
        client
            .current_token()
            .filter(|t| !t.is_empty() && !t.contains(['\n', '\r']))
            .ok_or_else(|| anyhow!("missing token"))
    }
    .await;
    match token {
        Ok(token) => print!("{}", response(Some(&token))),
        Err(_) => {
            print!("{}", response(None));
            eprintln!(
                "could not verify the session; check the connection, or sign in again \
                 with `fj auth login --fjord`"
            );
        }
    }
    Ok(())
}

fn refusal(decision: &Decision) -> Option<(String, String)> {
    match decision {
        Decision::Ignore => Some((String::new(), String::new())),
        Decision::Instance(id) => Some((
            response(None),
            format!("select this instance with `fj instances use {id}`"),
        )),
        Decision::Upgrade => Some((
            response(None),
            "git 2.46 or newer is needed for plain git; fj's own commands still work".into(),
        )),
        Decision::Answer => None,
    }
}

fn response(token: Option<&str>) -> String {
    match token {
        Some(token) => {
            format!("capability[]=authtype\nauthtype=Bearer\ncredential={token}\nephemeral=true\n")
        }
        None => "quit=1\n".into(),
    }
}

#[cfg(test)]
#[path = "auth_git_credential_tests.rs"]
mod tests;
