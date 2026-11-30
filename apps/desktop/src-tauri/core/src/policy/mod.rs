//! Webview lockdown policies. Pure functions; every branch is covered by the
//! policy matrices in the tests.

pub mod bridge;
pub mod download;
pub mod external;
pub mod navigation;
pub mod requests;
