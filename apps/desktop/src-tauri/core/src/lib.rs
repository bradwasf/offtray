//! Testable logic of the Offtray desktop app. Nothing here needs a running
//! webview: policies (navigation, requests, bridge, downloads, external
//! links), the host supervisor and its state machine, the Keychain broker,
//! the session handshake, connection validation and server checks.

pub mod connection;
pub mod handshake;
pub mod http;
pub mod identity;
pub mod layout;
pub mod menu;
pub mod origin;
pub mod policy;
pub mod scripts;
pub mod secrets;
pub mod settings;
pub mod supervisor;
