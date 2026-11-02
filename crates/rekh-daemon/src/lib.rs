//! In-memory Scout Daemon and client for sub-15ms queries.

pub mod client;
pub mod local;
pub mod server;
pub mod service;
pub mod shadow;
pub mod speculative;

pub use client::DaemonClient;
pub use local::LocalEngineService;
pub use server::DaemonServer;
pub use service::EngineService;
pub use shadow::ShadowRunner;

use std::path::{Path, PathBuf};

pub fn socket_path(root: &Path) -> PathBuf {
    scout_store::resolve_store_dir(root).join("daemon.sock")
}

/// Helper to get an EngineService: first tries daemon with 20ms timeout, falls back to local.
pub fn get_service(root: &Path) -> Box<dyn EngineService> {
    if let Some(client) = DaemonClient::connect(root, std::time::Duration::from_millis(20)) {
        Box::new(client)
    } else {
        Box::new(LocalEngineService::new(root.to_path_buf()))
    }
}
