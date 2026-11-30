//! Logs never carry credentials, addresses, subjects or folder names, even at
//! TRACE level and with `log` records of the protocol crates bridged in.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::assert_is_empty,
    clippy::too_many_lines,
    clippy::large_futures
)]

mod common;

use std::io::Write as _;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use common::{PASSWORD, Profile, USER, cancel, drain};
use offtray_contracts::provider::{Envelope, ProviderAdapter, SendRequest};
use offtray_testkit_protocols::{SyntheticMessage, TlsMode};

fn send_request() -> SendRequest {
    SendRequest {
        raw: Bytes::from(
            SyntheticMessage::new("x")
                .message_id("<x@example.test>")
                .to_bytes(),
        ),
        envelope: Envelope {
            from: USER.to_owned(),
            to: vec!["to@example.test".to_owned()],
        },
        identity_key: "primary".to_owned(),
        draft_key: None,
        message_id: "<x@example.test>".to_owned(),
    }
}

/// Collects everything the adapter logs (tracing, and `log` records bridged
/// into tracing) at TRACE level.
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn logs_carry_no_credentials_addresses_or_folder_names() {
    let capture = Capture::default();
    let writer = capture.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    // Global: this binary holds only this test, and `log` records from the
    // protocol crates are bridged too.
    tracing::subscriber::set_global_default(subscriber).unwrap();
    tracing_log::LogTracer::init().unwrap();
    let h = harness!(Profile {
        smtp_mode: TlsMode::Starttls,
        ..Profile::full()
    });
    h.fakes
        .imap_create_folder(&h.imap, "Private Folder Name", None, true)
        .await
        .unwrap();
    h.seed("Private Folder Name", 2, 0).await;
    let adapter = h.connected().await;
    drain(&adapter, None, None, 50).await;
    adapter.send(send_request(), &cancel()).await.unwrap();
    let mut out = Vec::new();
    out.write_all(&capture.0.lock().unwrap()).unwrap();
    let text = String::from_utf8_lossy(&out);
    assert!(!text.is_empty(), "the adapter logs something");
    for secret in [
        PASSWORD,
        USER,
        "Private Folder Name",
        "to@example.test",
        "Subject",
    ] {
        assert!(!text.contains(secret), "log contains {secret}: {text}");
    }
    h.finish().await;
}
