use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aw_daemon::{Daemon, DaemonClient, DaemonLaunchOptions, DaemonState, RunningDaemon};
use tempfile::TempDir;

use crate::FakeClock;

pub const DEFAULT_TEST_DAEMON_TOML: &str = r#"# Test Daemon configuration
schema = 1

[defaults]
preset = "assisted"
"#;

/// Reusable in-process real Axum Daemon harness backed by a `TempDir` SQLite WAL
/// database, `0600` UDS socket, `0600` headless secrets file, and injectable [`FakeClock`].
///
/// Designed as the primary E2E test seam for ticket #293 and downstream tickets (#294–#305).
pub struct TestDaemon {
    _tempdir: TempDir,
    clock: FakeClock,
    running: Option<RunningDaemon>,
    socket_path: PathBuf,
    config_path: PathBuf,
    data_dir: PathBuf,
    tcp_addr: Option<SocketAddr>,
}

impl TestDaemon {
    pub async fn start_default() -> Self {
        Self::start_with_toml(DEFAULT_TEST_DAEMON_TOML, false).await
    }

    pub async fn start_with_toml(daemon_toml: &str, with_tcp: bool) -> Self {
        let dir = TempDir::new().expect("create test daemon tempdir");
        let config_path = dir.path().join("daemon.toml");
        let data_dir = dir.path().join("data");
        // Keep socket filename short to stay well under macOS 104-byte sun_path limit.
        let socket_path = dir.path().join("d.sock");
        std::fs::write(&config_path, daemon_toml).expect("write test daemon.toml");

        let clock = FakeClock::default();
        let mut opts =
            DaemonLaunchOptions::new(config_path.clone(), socket_path.clone(), data_dir.clone());
        opts.clock = Arc::new(clock.clone());
        opts.headless_secrets_only = true;
        opts.enable_signals = false;
        opts.enable_file_watch = true;
        opts.watcher_debounce = Duration::from_millis(50);
        if with_tcp {
            opts.listen_tcp = Some("127.0.0.1:0".parse().expect("loopback addr"));
        }

        let running = Daemon::start(opts).await.expect("start test daemon");
        let tcp_addr = running.tcp_addr();

        Self {
            _tempdir: dir,
            clock,
            running: Some(running),
            socket_path,
            config_path,
            data_dir,
            tcp_addr,
        }
    }

    pub fn clock(&self) -> &FakeClock {
        &self.clock
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    pub fn config_path(&self) -> &Path {
        &self.config_path
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn tcp_addr(&self) -> Option<SocketAddr> {
        self.tcp_addr
    }

    pub fn state(&self) -> &Arc<DaemonState> {
        self.running
            .as_ref()
            .expect("test daemon still running")
            .state()
    }

    pub fn uds_client(&self) -> DaemonClient {
        DaemonClient::unix(&self.socket_path)
    }

    pub fn tcp_client(&self) -> Option<DaemonClient> {
        self.tcp_addr
            .map(|addr| DaemonClient::http(format!("http://{addr}")))
    }

    pub async fn shutdown(mut self) {
        if let Some(running) = self.running.take() {
            running.shutdown().await;
        }
    }
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        if let Some(running) = self.running.take() {
            running.shutdown_token().cancel();
        }
    }
}
