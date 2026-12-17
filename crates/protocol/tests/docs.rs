//! `docs/protocol.md` against the method tables: each API's section names every method and
//! notification of that API in full (`` `name` `` or `` `name {params}` ``), and the method
//! column of its tables names no method the API doesn't have.
//!
//! With `CONTROLROOM_PROTOCOL_DOC_REQUIRED` set (the `protocol-doc` Nix check), a source tree
//! without the doc is an error instead of a skip: the plain `test` check sees only the Cargo
//! sources.

use std::path::Path;

use controlroom_protocol::accounts::AccountsRequest;
use controlroom_protocol::agent::{AgentNotification, AgentRequest};
use controlroom_protocol::agentd::{AgentdNotification, AgentdRequest};
use controlroom_protocol::ui::{UiNotification, UiRequest};

/// An API's section of the doc (from its heading to the next heading) and its names.
struct Api {
    heading: &'static str,
    names: Vec<&'static str>,
}

fn apis() -> Vec<Api> {
    let names = |methods: &[&'static str], notifications: &[&'static str]| {
        methods.iter().chain(notifications).copied().collect()
    };
    vec![
        Api {
            heading: "## 5. Agent daemon API",
            names: names(AgentdRequest::METHODS, AgentdNotification::NOTIFICATIONS),
        },
        Api {
            heading: "### 5.1 Models API",
            names: names(AccountsRequest::METHODS, &[]),
        },
        Api {
            heading: "## 6. UI API",
            names: names(UiRequest::METHODS, UiNotification::NOTIFICATIONS),
        },
        Api {
            heading: "## 7. Agent API",
            names: names(AgentRequest::METHODS, AgentNotification::NOTIFICATIONS),
        },
    ]
}

fn doc() -> Option<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/protocol.md");
    match std::fs::read_to_string(&path) {
        Ok(doc) => Some(doc),
        Err(_) => {
            assert!(
                std::env::var_os("CONTROLROOM_PROTOCOL_DOC_REQUIRED").is_none(),
                "CONTROLROOM_PROTOCOL_DOC_REQUIRED is set but {} can't be read",
                path.display()
            );
            eprintln!("skipping the protocol doc check: no {}", path.display());
            None
        }
    }
}

/// The lines after the line starting with `heading`, up to the next heading.
fn section<'a>(doc: &'a str, heading: &str) -> Vec<&'a str> {
    let mut lines = doc.lines().skip_while(|l| !l.starts_with(heading));
    assert!(
        lines.next().is_some(),
        "docs/protocol.md has no {heading:?}"
    );
    lines.take_while(|l| !l.starts_with('#')).collect()
}

/// Whether `token` looks like a method name with a namespace (`session.create`).
fn dotted(token: &str) -> bool {
    token.contains('.')
        && token.split('.').all(|part| {
            !part.is_empty() && part.chars().all(|c| c.is_ascii_lowercase() || c == '_')
        })
}

/// The leading words of the `` `code` `` spans in the first cell of each table row.
fn method_column<'a>(lines: &[&'a str]) -> Vec<&'a str> {
    lines
        .iter()
        .filter_map(|line| line.strip_prefix('|')?.split(" | ").next())
        .flat_map(|cell| cell.split('`').skip(1).step_by(2))
        .filter_map(|code| code.split([' ', '{']).next())
        .collect()
}

#[test]
fn every_method_is_documented_in_its_apis_section() {
    let Some(doc) = doc() else { return };
    let mut problems = Vec::new();
    for api in apis() {
        let text = section(&doc, api.heading).join("\n");
        for name in &api.names {
            let named = |after: &str| text.contains(&format!("`{name}{after}"));
            if !(named("`") || named(" ") || named("{")) {
                problems.push(format!("{}: `{name}` isn't documented", api.heading));
            }
        }
        for token in method_column(&section(&doc, api.heading)) {
            if dotted(token) && !api.names.contains(&token) {
                problems.push(format!(
                    "{}: `{token}` is no method of this API",
                    api.heading
                ));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "docs/protocol.md:\n{}",
        problems.join("\n")
    );
}
