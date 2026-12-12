//! Headless Axum Daemon owning workflow execution, configuration write-back,
//! managed secrets, and the versioned HTTP/WebSocket control protocol.

pub mod api;
pub mod auth;
pub mod client;
pub mod forwarder;
pub mod routing;
pub mod server;
pub mod state;
mod tracker_routes;

pub const API_VERSION: &str = "v1";

pub use auth::{OperatorPrincipal, RequestOrigin, hash_operator_token};
pub use client::{ClientError, DaemonClient, DaemonHttpResponse};
pub use forwarder::{
    ForwarderError, ForwarderTokenRequest, IssuedForwarderToken, LoopbackGatewayForwarder,
};
pub use routing::{
    GatewayLaunchPolicy, PreparedRouteLaunch, RouteResolverService, effective_route_strategy,
    run_standalone_smoke,
};
pub use server::{Daemon, DaemonLaunchOptions, RunningDaemon, build_router};
pub use state::{ConfigSnapshot, DaemonApiError, DaemonError, DaemonState, ReloadOutcome};
