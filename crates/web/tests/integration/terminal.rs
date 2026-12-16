//! Terminal stream WebSockets: the same Origin and login rules as `/api/ws`, and a 404 for a
//! terminal no declared agent owns (or a malformed id), before any upgrade.

use super::common::*;

fn path(agent: &str, terminal: &str) -> String {
    format!("/api/stream/terminal/{agent}/{terminal}")
}

const TERMINAL: &str = "01HZY3K6W8Q9X2V4N7B5C1D3EB";

#[tokio::test]
async fn terminal_upgrades_need_our_origin_a_login_and_the_agents_terminal() {
    let s = dev_server().await;
    let cookie = dev_login(&s).await;
    let terminal = path("agent-alpha", TERMINAL);
    for origin in [None, Some("https://evil.example.com"), Some("null")] {
        let refused = ws_connect_to(&s, &terminal, origin, Some(&cookie))
            .await
            .err();
        assert_eq!(refused, Some(403), "{origin:?}");
    }
    let origin = s.origin.clone();
    assert_eq!(
        ws_connect_to(&s, &terminal, Some(&origin), None)
            .await
            .err(),
        Some(401)
    );
    assert_eq!(
        ws_connect_to(
            &s,
            &terminal,
            Some(&origin),
            Some("controlroom_session=forged")
        )
        .await
        .err(),
        Some(401)
    );
    // Signed in: no agent owns it (none is declared here), or the id is malformed: a 404.
    assert_eq!(
        ws_connect_to(&s, &terminal, Some(&origin), Some(&cookie))
            .await
            .err(),
        Some(404)
    );
    assert_eq!(
        ws_connect_to(
            &s,
            &path("agent-alpha", "nope"),
            Some(&origin),
            Some(&cookie)
        )
        .await
        .err(),
        Some(404)
    );
    s.server.shutdown().await.unwrap();
}
