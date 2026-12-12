//! Pure-Rust Ratatui TUI client communicating strictly over the Daemon's
//! `/api/v1/...` REST and `/api/v1/ws` WebSocket endpoints (ADR-0005).
//!
//! Never accesses Daemon SQLite directly.

use aw_daemon::DaemonClient;
use aw_daemon::api::StatusResponse;
use ratatui::Frame;
use ratatui::widgets::{Block, Borders, Paragraph};

/// TUI-as-client boundary holding the typed [`DaemonClient`] connection.
#[derive(Debug, Clone)]
pub struct TuiClient {
    daemon: DaemonClient,
}

impl TuiClient {
    pub fn new(daemon: DaemonClient) -> Self {
        Self { daemon }
    }

    pub fn daemon(&self) -> &DaemonClient {
        &self.daemon
    }
}

/// Renders a minimal status banner frame for the TUI bootstrap scaffold.
pub fn render_status_banner(frame: &mut Frame<'_>, status: &StatusResponse) {
    let text = format!(
        "agent-workflows v{} | config: {} | projects: {}",
        status.version, status.config_status, status.project_count
    );
    let widget = Paragraph::new(text).block(
        Block::default()
            .title("agent-workflows")
            .borders(Borders::ALL),
    );
    frame.render_widget(widget, frame.area());
}

/// Version marker ensuring `aw-tui` is compiled into the single `agent-workflows` binary.
pub fn tui_crate_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn renders_status_banner_with_test_backend() {
        let backend = TestBackend::new(60, 5);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let status = StatusResponse {
            version: "0.1.0".to_string(),
            api_version: "v1".to_string(),
            started_at: Default::default(),
            now: Default::default(),
            uptime_seconds: 12,
            socket_path: "/tmp/d.sock".to_string(),
            config_etag: "\"sha256-test\"".to_string(),
            config_status: "ok".to_string(),
            config_error: None,
            project_count: 2,
            projects: vec!["a".into(), "b".into()],
            harnesses: vec![],
            gateways: vec![],
            routes: vec![],
        };

        terminal
            .draw(|f| render_status_banner(f, &status))
            .expect("draw frame");

        let buffer = terminal.backend().buffer();
        let rendered: String = buffer.content().iter().map(|c| c.symbol()).collect();
        assert!(rendered.contains("agent-workflows v0.1.0"));
        assert!(rendered.contains("projects: 2"));
    }
}
