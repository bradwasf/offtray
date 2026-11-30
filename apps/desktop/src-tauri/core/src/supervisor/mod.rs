//! Host mode: supervision of the local `offtray-server` child process.

pub mod host;
pub mod lock;
pub mod log;
pub mod state;

pub use host::{HostConfig, HostEvent, HostHandle, HostSecrets, HostStatus, spawn};
pub use state::{RestartPolicy, Timings};
