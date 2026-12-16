//! A session's working directory in the agent's VM (spec §6.3, R19): a path the user typed
//! (absolute, or under the agent's home as `~/…`), the parent's for a subagent, or by default
//! `~/work/<name>-<id8>`, the session's name as a slug and the last eight characters of its id.
//! It is fixed at creation, so a rename never moves the agent's work; the launch creates it.

use controlroom_protocol::RpcError;
use controlroom_protocol::ids::{RemotePath, SessionId};

use crate::errors::invalid_params;

/// The longest slug taken from a session's name.
const MAX_SLUG: usize = 40;

/// The longest working directory accepted.
const MAX_PATH: usize = 4096;

/// The default working directory of session `id` named `name`.
pub(crate) fn default_workdir(name: Option<&str>, id: SessionId) -> RemotePath {
    let mut slug = String::new();
    for c in name.unwrap_or_default().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    slug.truncate(MAX_SLUG);
    let slug = slug.trim_end_matches('-');
    let slug = if slug.is_empty() { "session" } else { slug };
    let id = id.to_string().to_ascii_lowercase();
    let id8 = &id[id.len() - 8..];
    RemotePath::new(format!("~/work/{slug}-{id8}"))
}

/// A typed working directory, checked: absolute or under the agent's home, without `..`.
pub(crate) fn typed_workdir(path: &RemotePath) -> Result<RemotePath, RpcError> {
    let path = path.as_str().trim();
    let under_home = path == "~" || path.starts_with("~/");
    let ok = (path.starts_with('/') || under_home)
        && path.len() <= MAX_PATH
        && !path.contains(['\0', '\n', '\r'])
        && !path.split('/').any(|part| part == "..");
    if ok {
        Ok(RemotePath::new(path))
    } else {
        Err(invalid_params(format!(
            "the working directory {path:?} must be absolute or under ~/, without \"..\""
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_name_the_session() {
        let id: SessionId = "01HZY3K4M5N6P7Q8R9S0T1V2W3".parse().unwrap();
        let dir = |name: Option<&str>| default_workdir(name, id).as_str().to_owned();
        assert_eq!(dir(Some("Fix the build!")), "~/work/fix-the-build-s0t1v2w3");
        assert_eq!(dir(Some("  ---  ")), "~/work/session-s0t1v2w3");
        assert_eq!(dir(None), "~/work/session-s0t1v2w3");
        assert_eq!(dir(Some("Ünïcode only")), "~/work/n-code-only-s0t1v2w3");
        let long = dir(Some(&"a".repeat(80)));
        assert_eq!(long, format!("~/work/{}-s0t1v2w3", "a".repeat(40)));
    }

    #[test]
    fn typed_paths_are_absolute_or_under_home() {
        for ok in ["/srv/repo", "~/src/app", "~", " ~/x "] {
            assert!(typed_workdir(&RemotePath::new(ok)).is_ok(), "{ok}");
        }
        assert_eq!(
            typed_workdir(&RemotePath::new(" ~/x ")).unwrap().as_str(),
            "~/x"
        );
        for bad in ["relative", "~alice/x", "/srv/../etc", "~/a\nb", ""] {
            assert!(typed_workdir(&RemotePath::new(bad)).is_err(), "{bad:?}");
        }
    }
}
