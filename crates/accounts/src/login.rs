//! `controlroom-accounts login <provider>`: a sign-in to a subscription from a terminal (spec
//! §11.3); Settings › Models does the same from the UI. It runs pi interactively on the service's
//! pi agent dir (`<state>/agent`, `PI_CODING_AGENT_DIR`), where the user signs in with pi's
//! `/login <provider>`; pi stores the credential in that dir's `auth.json`, where the running
//! service picks it up. Afterwards it checks that an OAuth credential for the provider is there.
//!
//! Run it as the service's user, in a login shell (its user's packages are on that PATH), e.g.
//! `sudo su -s /bin/sh -l controlroom-accounts -c 'controlroom-accounts login openai-codex'`. No
//! credential is ever printed.

use std::path::PathBuf;
use std::process::{Command, ExitCode};

use anyhow::{Context, bail};
use controlroom_credentials::fsutil::create_private_dir;
use serde_json::Value;

use crate::dirs::Dirs;

/// Arguments of `controlroom-accounts login`.
#[derive(Debug, clap::Args)]
pub struct Args {
    /// State directory [default: $STATE_DIRECTORY, else /var/lib/controlroom-accounts].
    #[arg(long)]
    state_dir: Option<PathBuf>,
    /// pi: a path, or a program on PATH.
    #[arg(long, default_value = "controlroom-pi")]
    pi: String,
    /// The pi provider id, e.g. the subscription's provider.
    provider: String,
}

/// Runs the subcommand.
pub fn run(args: Args) -> ExitCode {
    match login(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("controlroom-accounts login: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn login(args: &Args) -> anyhow::Result<()> {
    let dirs = Dirs::resolve(args.state_dir.as_ref())?;
    let agent_dir = dirs.pi_agent_dir();
    create_private_dir(&agent_dir)?;
    let provider = &args.provider;
    eprintln!(
        "Starting pi on {agent_dir}. Sign in with `/login {provider}`, then quit pi (/quit)."
    );
    let status = Command::new(&args.pi)
        .current_dir(agent_dir.as_path())
        .env("PI_CODING_AGENT_DIR", agent_dir.as_path())
        .status()
        .with_context(|| format!("starting {}", args.pi))?;
    if !status.success() {
        eprintln!("pi exited with {status}");
    }
    let auth = std::fs::read_to_string(agent_dir.join("auth.json").as_path()).unwrap_or_default();
    if has_oauth(&auth, provider) {
        eprintln!("{provider}: signed in; agents that declare it use it from now on");
        Ok(())
    } else {
        bail!("no OAuth credential for {provider} in {agent_dir}/auth.json")
    }
}

/// Whether `auth.json` holds an OAuth credential for `provider`.
fn has_oauth(auth: &str, provider: &str) -> bool {
    serde_json::from_str::<Value>(auth)
        .ok()
        .and_then(|auth| {
            auth.get(provider)?
                .get("type")?
                .as_str()
                .map(|t| t == "oauth")
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_oauth_credentials_count() {
        let auth = r#"{"sub": {"type": "oauth", "access": "a"}, "key": {"type": "api_key"}}"#;
        assert!(has_oauth(auth, "sub"));
        assert!(!has_oauth(auth, "key"));
        assert!(!has_oauth(auth, "other"));
        assert!(!has_oauth("not json", "sub"));
    }
}
