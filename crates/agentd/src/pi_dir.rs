//! `controlroom-agentd pi-config --dir DIR`: writes pi's agent dir from the JSON on stdin
//! ([`PiFiles`]). The daemon runs it as the agent's user (see `crate::models`), so the files
//! are the agent's: pi rewrites its settings and keeps its sessions there.

use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;

use controlroom_credentials::AbsPath;
use controlroom_credentials::pi_config::PiFiles;

/// Arguments of `controlroom-agentd pi-config`.
#[derive(Debug, clap::Args)]
pub struct Args {
    /// pi's agent dir.
    #[arg(long)]
    dir: PathBuf,
}

/// Runs the subcommand.
pub fn run(args: Args) -> ExitCode {
    let result = (|| -> anyhow::Result<()> {
        let dir = AbsPath::from_path(&args.dir)?;
        let mut input = Vec::new();
        std::io::stdin().read_to_end(&mut input)?;
        let files: PiFiles = serde_json::from_slice(&input)?;
        files.write(&dir)?;
        Ok(())
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("controlroom-agentd pi-config: {e:#}");
            ExitCode::FAILURE
        }
    }
}
