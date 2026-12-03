//! Running a credential command with a deadline and captured output.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process};

/// How long a command that timed out gets to exit on SIGTERM before it is killed. pi's lock
/// library releases `auth.json.lock` on SIGTERM, but not on SIGKILL.
const TERM_GRACE: Duration = Duration::from_secs(2);

/// What a finished command printed.
pub(super) struct Captured {
    /// Exit status 0.
    pub success: bool,
    /// Stdout, lossily decoded.
    pub stdout: String,
    /// Stderr, lossily decoded.
    pub stderr: String,
}

/// Why a command produced no [`Captured`].
#[derive(Debug)]
pub(super) enum RunError {
    /// It could not be started.
    Spawn(std::io::Error),
    /// It didn't finish in time and was stopped (SIGTERM, then SIGKILL).
    TimedOut,
}

/// A started command whose outputs are being read.
pub(super) struct Running {
    child: Child,
    stdout: JoinHandle<String>,
    stderr: JoinHandle<String>,
}

impl Running {
    /// Starts `command` with stdin closed and both outputs captured.
    pub fn spawn(mut command: Command) -> Result<Self, RunError> {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(RunError::Spawn)?;
        let stdout = drain(child.stdout.take());
        let stderr = drain(child.stderr.take());
        Ok(Self {
            child,
            stdout,
            stderr,
        })
    }

    /// The child's process id.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Waits until the command exits, or stops it once `timeout` has passed since now.
    pub fn wait(mut self, timeout: Duration) -> Result<Captured, RunError> {
        let deadline = Instant::now() + timeout;
        let status = loop {
            match self.child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    self.stop();
                    return Err(RunError::TimedOut);
                }
            }
        };
        Ok(Captured {
            success: status.success(),
            stdout: self.stdout.join().unwrap_or_default(),
            stderr: self.stderr.join().unwrap_or_default(),
        })
    }

    /// SIGTERM, then SIGKILL after [`TERM_GRACE`]; reaps the child either way.
    fn stop(&mut self) {
        let pid = i32::try_from(self.child.id()).ok().and_then(Pid::from_raw);
        if let Some(pid) = pid {
            let _ = kill_process(pid, Signal::TERM);
            let grace = Instant::now() + TERM_GRACE;
            while Instant::now() < grace {
                if matches!(self.child.try_wait(), Ok(Some(_)) | Err(_)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Runs `command` with stdin closed and both outputs captured, stopping it after `timeout`.
pub(super) fn run(command: Command, timeout: Duration) -> Result<Captured, RunError> {
    Running::spawn(command)?.wait(timeout)
}

/// Reads a pipe to the end on a thread, so a chatty child can't block on a full pipe.
fn drain(pipe: Option<impl Read + Send + 'static>) -> JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_that_times_out_gets_sigterm_first() {
        let t = tempfile::tempdir().unwrap();
        let marker = t.path().join("terminated");
        let mut command = Command::new("/bin/sh");
        // The shell traps TERM (as Node releases its locks on it) and leaves a marker.
        command.arg("-c").arg(format!(
            "trap 'touch {}; exit 143' TERM; while :; do sleep 0.05; done",
            marker.display()
        ));
        let started = Instant::now();
        assert!(matches!(
            run(command, Duration::from_millis(200)),
            Err(RunError::TimedOut)
        ));
        assert!(marker.exists(), "SIGTERM came first");
        assert!(started.elapsed() < TERM_GRACE + Duration::from_secs(1));
    }

    #[test]
    fn a_command_ignoring_sigterm_is_killed() {
        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg("trap '' TERM; while :; do sleep 0.05; done");
        assert!(matches!(
            run(command, Duration::from_millis(100)),
            Err(RunError::TimedOut)
        ));
    }
}
