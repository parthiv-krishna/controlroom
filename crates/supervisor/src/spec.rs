//! The spawn spec: what a supervisor runs and how.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use controlroom_transcript::ProcessKind;
use serde::{Deserialize, Serialize};

/// Default for [`SpawnSpec::max_line_bytes`].
pub const DEFAULT_MAX_LINE_BYTES: u64 = 16 << 20;

/// Upper bound for [`SpawnSpec::max_line_bytes`], so every record stays well under
/// the transcript's record limit even with worst-case JSON escaping.
pub const MAX_LINE_BYTES: u64 = 16 << 20;

/// What a supervisor runs and how. Serialized as JSON on the `supervise` command line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpawnSpec {
    /// What kind of process this is. A `pty` child runs on a terminal (see the crate docs).
    pub kind: ProcessKind,
    /// The program to execute, directly (`argv[0]` is looked up in `PATH`). Wrappers such
    /// as `$SHELL -lc 'exec <cmd>'` are passed this way. The child's stdin is a pipe the
    /// supervisor keeps open (a terminal's child has the PTY instead).
    pub argv: Vec<String>,
    /// Absolute working directory of the child.
    pub cwd: PathBuf,
    /// File of `KEY=VALUE` lines added to the child's environment (see [`parse_env`]).
    /// Secrets go here, never into argv (which other processes can read).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_file: Option<PathBuf>,
    /// Longest stdout/stderr line logged in full (default [`DEFAULT_MAX_LINE_BYTES`]);
    /// longer lines are cut and marked `truncated`. Also the longest accepted `write`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_line_bytes: Option<u64>,
    /// Opaque labels recorded in the `meta` record (for example `driver=pi`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
}

/// Why a spawn spec is unusable.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SpecError {
    /// The kind is unknown.
    #[error("unsupported process kind {0:?}")]
    UnsupportedKind(ProcessKind),
    /// `argv` is empty or contains NUL bytes.
    #[error("invalid argv: {0}")]
    InvalidArgv(&'static str),
    /// `cwd` is not absolute.
    #[error("cwd {0:?} is not absolute")]
    RelativeCwd(PathBuf),
    /// `env_file` is not absolute.
    #[error("env file {0:?} is not absolute")]
    RelativeEnvFile(PathBuf),
    /// `max_line_bytes` is 0 or above [`MAX_LINE_BYTES`].
    #[error("max_line_bytes must be between 1 and {MAX_LINE_BYTES}")]
    LineCap,
}

impl SpawnSpec {
    /// Checks the spec without touching the file system.
    pub fn validate(&self) -> Result<(), SpecError> {
        match self.kind {
            ProcessKind::Agent | ProcessKind::Pty => {}
            kind @ ProcessKind::Unknown => {
                return Err(SpecError::UnsupportedKind(kind));
            }
        }
        if self.argv.first().is_none_or(String::is_empty) {
            return Err(SpecError::InvalidArgv("empty argv"));
        }
        if self.argv.iter().any(|a| a.contains('\0')) {
            return Err(SpecError::InvalidArgv("NUL in argv"));
        }
        if !self.cwd.is_absolute() {
            return Err(SpecError::RelativeCwd(self.cwd.clone()));
        }
        if let Some(env_file) = &self.env_file
            && !env_file.is_absolute()
        {
            return Err(SpecError::RelativeEnvFile(env_file.clone()));
        }
        if let Some(max) = self.max_line_bytes
            && !(1..=MAX_LINE_BYTES).contains(&max)
        {
            return Err(SpecError::LineCap);
        }
        Ok(())
    }

    /// The line cap in effect.
    pub fn line_cap(&self) -> u64 {
        self.max_line_bytes.unwrap_or(DEFAULT_MAX_LINE_BYTES)
    }
}

/// Reads an env file; see [`parse_env`].
pub fn read_env_file(path: &Path) -> anyhow::Result<Vec<(String, String)>> {
    use anyhow::Context as _;
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("reading env file {}", path.display()))?;
    parse_env(&content).with_context(|| format!("in env file {}", path.display()))
}

/// Parses `KEY=VALUE` lines. Blank lines and lines starting with `#` are skipped;
/// values are taken literally (no quoting or expansion), as with `docker --env-file`.
pub fn parse_env(content: &str) -> anyhow::Result<Vec<(String, String)>> {
    let mut vars = Vec::new();
    for (n, line) in content.lines().enumerate() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            anyhow::bail!("line {}: expected KEY=VALUE", n + 1);
        };
        if key.is_empty() || key.contains(|c: char| c.is_whitespace() || c == '\0') {
            anyhow::bail!("line {}: invalid variable name {key:?}", n + 1);
        }
        if value.contains('\0') {
            anyhow::bail!("line {}: value contains NUL", n + 1);
        }
        vars.push((key.to_owned(), value.to_owned()));
    }
    Ok(vars)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(argv: &[&str]) -> SpawnSpec {
        SpawnSpec {
            kind: ProcessKind::Agent,
            argv: argv.iter().map(|&a| a.to_owned()).collect(),
            cwd: "/home/alice".into(),
            env_file: None,
            max_line_bytes: None,
            labels: BTreeMap::new(),
        }
    }

    #[test]
    fn json_shape() {
        let json = r#"{"kind":"agent","argv":["sh","-lc","exec cat"],"cwd":"/src"}"#;
        let parsed: SpawnSpec = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.kind, ProcessKind::Agent);
        assert_eq!(parsed.argv, ["sh", "-lc", "exec cat"]);
        assert_eq!(parsed.line_cap(), DEFAULT_MAX_LINE_BYTES);
        assert_eq!(serde_json::to_string(&parsed).unwrap(), json);
    }

    #[test]
    fn validation() {
        spec(&["sh", "-lc", "exec cat"]).validate().unwrap();

        let bad = [
            (spec(&[]), "empty argv"),
            (spec(&[""]), "empty program"),
            (spec(&["a\0"]), "nul"),
            (
                SpawnSpec {
                    kind: ProcessKind::Unknown,
                    ..spec(&["x"])
                },
                "unknown kind",
            ),
            (
                SpawnSpec {
                    cwd: "rel".into(),
                    ..spec(&["x"])
                },
                "cwd",
            ),
            (
                SpawnSpec {
                    max_line_bytes: Some(MAX_LINE_BYTES + 1),
                    ..spec(&["x"])
                },
                "cap",
            ),
        ];
        for (spec, what) in bad {
            assert!(spec.validate().is_err(), "{what}");
        }
    }

    #[test]
    fn env_file_format() {
        let vars = parse_env("# comment\n\nA=1\nB=x=y \nEMPTY=\n").unwrap();
        assert_eq!(
            vars,
            [
                ("A".into(), "1".into()),
                ("B".into(), "x=y ".into()),
                ("EMPTY".into(), String::new())
            ]
        );
        for bad in ["NOVALUE\n", "=x\n", "A B=x\n"] {
            assert!(parse_env(bad).is_err(), "{bad}");
        }
    }
}
