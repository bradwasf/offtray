//! Endpoint policy matrix, presets and the factory (`setup`, `create_adapter`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::assert_is_empty,
    clippy::too_many_lines,
    clippy::large_futures
)]

mod common;

use std::net::IpAddr;
use std::sync::Arc;

use async_trait::async_trait;
use common::{PASSWORD, Profile, TestResolver, USER, cancel};
use offtray_contracts::ErrorCategory;
use offtray_contracts::api::{
    CreateAccountRequest, ImapSmtpAccountRequest, ImapSmtpSettings, MockAccountRequest,
    PasswordAuth, PasswordAuthType,
};
use offtray_contracts::capabilities::{ServerEndpoint, SupportStatus, TransportSecurity};
use offtray_contracts::provider::{
    ProviderAdapter, ProviderFactory, ProviderSetupContext, SecretJson, SystemClock,
};
use offtray_contracts::validate::Validate;
use offtray_provider_imap::endpoint::{
    AddressClass, EndpointRole, ResolveError, Resolver, classify, resolve_endpoint,
};
use offtray_provider_imap::presets::{is_public_preset, presets};
use offtray_provider_imap::{ImapSmtpConfig, ImapSmtpProviderFactory};

#[derive(Debug)]
struct Fixed(Result<Vec<IpAddr>, ResolveError>);

#[async_trait]
impl Resolver for Fixed {
    async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, ResolveError> {
        self.0.clone()
    }
}

fn to(addresses: &[&str]) -> Fixed {
    Fixed(Ok(addresses.iter().map(|a| a.parse().unwrap()).collect()))
}

fn ep(host: &str, port: u16, security: TransportSecurity) -> ServerEndpoint {
    ServerEndpoint {
        host: host.to_owned(),
        port,
        security,
    }
}

async fn outcome(
    endpoint: &ServerEndpoint,
    role: EndpointRole,
    allow: bool,
    resolver: &Fixed,
) -> String {
    match resolve_endpoint(endpoint, role, allow, resolver).await {
        Ok(v) => format!("ok:{}", v.addr.ip()),
        Err(e) => {
            assert_ne!(e.category, ErrorCategory::Tls);
            e.diagnostic.unwrap_or_default()
        }
    }
}

const PUBLIC: &str = "93.184.215.14";

#[tokio::test]
async fn rejects_ip_literals_encodings_and_local_names() {
    for (host, expected) in [
        ("127.0.0.1", "policy:ip-literal"),
        ("10.0.0.5", "policy:ip-literal"),
        ("93.184.215.14", "policy:ip-literal"),
        ("::1", "policy:ip-literal"),
        ("[::1]", "policy:ip-literal"),
        ("2130706433", "policy:ip-encoding"),
        ("0x7f000001", "policy:ip-encoding"),
        ("0177.0.0.1", "policy:ip-encoding"),
        ("127.1", "policy:ip-encoding"),
        ("0x7f.1", "policy:ip-encoding"),
        ("localhost", "policy:invalid-host"),
        ("mail.localhost", "policy:localhost"),
        ("bad host.example.com", "policy:invalid-host"),
        ("fe80::1%en0", "policy:zone-id"),
        ("mäil.example.com", "policy:non-ascii-host"),
    ] {
        let got = outcome(
            &ep(host, 993, TransportSecurity::Tls),
            EndpointRole::Imap,
            false,
            &to(&[PUBLIC]),
        )
        .await;
        assert_eq!(got, expected, "{host}");
    }
}

#[tokio::test]
async fn rejects_names_resolving_to_non_public_addresses() {
    for (address, class) in [
        ("127.0.0.1", "loopback"),
        ("10.1.2.3", "private"),
        ("172.16.9.9", "private"),
        ("192.168.1.1", "private"),
        ("100.64.0.1", "shared"),
        ("169.254.10.10", "link-local"),
        ("169.254.169.254", "metadata"),
        ("100.100.100.200", "metadata"),
        ("168.63.129.16", "metadata"),
        ("0.0.0.0", "unspecified"),
        ("224.0.0.1", "multicast"),
        ("255.255.255.255", "broadcast"),
        ("192.0.2.1", "documentation"),
        ("::1", "loopback"),
        ("::", "unspecified"),
        ("fe80::1", "link-local"),
        ("fd12:3456::1", "unique-local"),
        ("fd00:ec2::254", "metadata"),
        ("ff02::1", "multicast"),
        ("::ffff:127.0.0.1", "loopback"),
        ("::ffff:7f00:1", "loopback"),
        ("::ffff:169.254.169.254", "metadata"),
        ("::ffff:10.0.0.1", "private"),
        ("64:ff9b::a9fe:a9fe", "metadata"),
        ("2002:7f00:1::1", "loopback"),
    ] {
        let got = outcome(
            &ep("mail.example.com", 993, TransportSecurity::Tls),
            EndpointRole::Imap,
            false,
            &to(&[address]),
        )
        .await;
        assert_eq!(got, format!("policy:address-{class}"), "{address}");
    }
    assert_eq!(classify("8.8.8.8".parse().unwrap()), AddressClass::Public);
    assert_eq!(
        classify("2606:4700::6810:84e5".parse().unwrap()),
        AddressClass::Public
    );
}

#[tokio::test]
async fn validates_every_resolved_address_and_connects_to_the_validated_one() {
    let mail = ep("Mail.Example.COM.", 993, TransportSecurity::Tls);
    assert_eq!(
        outcome(&mail, EndpointRole::Imap, false, &to(&[PUBLIC, "10.0.0.1"])).await,
        "policy:address-private"
    );
    let v = resolve_endpoint(
        &mail,
        EndpointRole::Imap,
        false,
        &to(&["2606:4700::1", PUBLIC]),
    )
    .await
    .unwrap();
    // TLS is verified against the configured (normalized) name, the socket
    // goes to the validated address (IPv4 preferred).
    assert_eq!(v.tls_name(), "mail.example.com");
    assert_eq!(v.addr.to_string(), format!("{PUBLIC}:993"));
}

#[tokio::test]
async fn allow_private_network_lifts_only_address_and_port_rules() {
    let allow = true;
    let r = |a: &str| to(&[a]);
    let name = ep("mail.example.com", 993, TransportSecurity::Tls);
    assert_eq!(
        outcome(&name, EndpointRole::Imap, allow, &r("192.168.1.10")).await,
        "ok:192.168.1.10"
    );
    assert_eq!(
        outcome(&name, EndpointRole::Imap, allow, &r("127.0.0.1")).await,
        "ok:127.0.0.1"
    );
    assert_eq!(
        outcome(&name, EndpointRole::Imap, allow, &r("fd12::1")).await,
        "ok:fd12::1"
    );
    assert_eq!(
        outcome(
            &ep("192.168.1.10", 993, TransportSecurity::Tls),
            EndpointRole::Imap,
            allow,
            &r(PUBLIC)
        )
        .await,
        "ok:192.168.1.10"
    );
    // Still blocked:
    assert_eq!(
        outcome(&name, EndpointRole::Imap, allow, &r("169.254.169.254")).await,
        "policy:address-metadata"
    );
    assert_eq!(
        outcome(&name, EndpointRole::Imap, allow, &r("0.0.0.0")).await,
        "policy:address-unspecified"
    );
    assert_eq!(
        outcome(&name, EndpointRole::Imap, allow, &r("224.0.0.1")).await,
        "policy:address-multicast"
    );
    assert_eq!(
        outcome(
            &ep("2130706433", 993, TransportSecurity::Tls),
            EndpointRole::Imap,
            allow,
            &r(PUBLIC)
        )
        .await,
        "policy:ip-encoding"
    );
    assert_eq!(
        outcome(
            &ep("mail.example.com", 25, TransportSecurity::Starttls),
            EndpointRole::Smtp,
            allow,
            &r(PUBLIC)
        )
        .await,
        "policy:port-25"
    );
    // Port restriction lifted.
    assert_eq!(
        outcome(
            &ep("mail.example.com", 10_993, TransportSecurity::Tls),
            EndpointRole::Imap,
            allow,
            &r(PUBLIC)
        )
        .await,
        format!("ok:{PUBLIC}")
    );
}

#[tokio::test]
async fn port_policy() {
    use TransportSecurity::{Starttls, Tls};
    let r = to(&[PUBLIC]);
    let okv = format!("ok:{PUBLIC}");
    for (port, security, role, expected) in [
        (993, Tls, EndpointRole::Imap, okv.as_str()),
        (143, Starttls, EndpointRole::Imap, okv.as_str()),
        (143, Tls, EndpointRole::Imap, "policy:port-security"),
        (993, Starttls, EndpointRole::Imap, "policy:port-security"),
        (465, Tls, EndpointRole::Smtp, okv.as_str()),
        (587, Starttls, EndpointRole::Smtp, okv.as_str()),
        (25, Starttls, EndpointRole::Smtp, "policy:port-25"),
        (2525, Starttls, EndpointRole::Smtp, "policy:port"),
        (993, Tls, EndpointRole::Smtp, "policy:port"),
        (10_993, Tls, EndpointRole::Imap, "policy:port"),
    ] {
        let got = outcome(&ep("mail.example.com", port, security), role, false, &r).await;
        assert_eq!(got, expected, "{port} {security:?} {role:?}");
    }
}

#[tokio::test]
async fn maps_dns_failures() {
    let name = ep("mail.example.com", 993, TransportSecurity::Tls);
    let err = resolve_endpoint(
        &name,
        EndpointRole::Imap,
        false,
        &Fixed(Err(ResolveError::NotFound)),
    )
    .await
    .unwrap_err();
    assert_eq!(err.category, ErrorCategory::Permanent);
    let err = resolve_endpoint(
        &name,
        EndpointRole::Imap,
        false,
        &Fixed(Err(ResolveError::Temporary)),
    )
    .await
    .unwrap_err();
    assert_eq!(err.category, ErrorCategory::Transient);
    let err = resolve_endpoint(&name, EndpointRole::Imap, false, &Fixed(Ok(vec![])))
        .await
        .unwrap_err();
    assert_eq!(err.category, ErrorCategory::Permanent);
}

#[test]
fn presets_are_valid_honest_and_safe() {
    let all = presets();
    for p in &all {
        assert!(p.validate().is_ok(), "{}", p.id);
        assert_eq!(
            p.provider,
            offtray_contracts::capabilities::ProviderKind::ImapSmtp
        );
        assert_ne!(p.status, SupportStatus::LiveTested);
        assert!(!p.automatic_sent_copy);
        if p.id == "custom" {
            assert_eq!(p.status, SupportStatus::FixtureTested);
            assert!(p.imap.is_none() && p.smtp.is_none() && p.help_url.is_none());
        } else {
            assert_eq!(p.status, SupportStatus::Implemented);
            assert!(
                p.help_url
                    .as_deref()
                    .is_some_and(|u| u.starts_with("https://"))
            );
            let imap = p.imap.as_ref().unwrap();
            let smtp = p.smtp.as_ref().unwrap();
            assert!([993, 143].contains(&imap.port));
            assert!([465, 587].contains(&smtp.port));
        }
        let notes = p.notes.join(" ").to_ascii_lowercase();
        for forbidden in [
            "disable two",
            "disable 2",
            "turn off two",
            "turn off mfa",
            "turn off advanced data protection",
            "disable advanced data protection",
        ] {
            assert!(!notes.contains(forbidden), "{}", p.id);
        }
    }
    let ids: Vec<_> = all.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "icloud", "fastmail", "yahoo", "zoho", "zoho-pro", "gmx", "mail-com", "custom"
        ]
    );
    assert!(!ids.iter().any(|id| {
        ["gmail", "outlook", "microsoft", "hotmail", "office", "aol"]
            .iter()
            .any(|x| id.contains(x))
    }));
    let icloud = all.iter().find(|p| p.id == "icloud").unwrap();
    assert_eq!(
        icloud.auth_methods,
        [offtray_contracts::capabilities::AuthMethod::AppPassword]
    );
    assert!(is_public_preset(Some("fastmail")));
    assert!(!is_public_preset(Some("custom")));
    assert!(!is_public_preset(None));
    assert!(!is_public_preset(Some("unknown")));
}

/* ----------------------------------------------------------------- factory */

fn setup_context() -> ProviderSetupContext {
    ProviderSetupContext {
        cancel: cancel(),
        clock: Arc::new(SystemClock),
        authorization: None,
    }
}

fn account(h: &common::Harness, preset: Option<&str>, password: &str) -> ImapSmtpAccountRequest {
    ImapSmtpAccountRequest {
        preset_id: preset.map(str::to_owned),
        display_name: "Test User".to_owned(),
        email_address: USER.to_owned(),
        settings: ImapSmtpSettings {
            imap: h.imap_endpoint(),
            smtp: h.smtp_endpoint(),
            auth: PasswordAuth {
                auth_type: PasswordAuthType::Password,
                username: USER.to_owned(),
                smtp_username: None,
                imap_username_fallback: None,
                password: password.to_owned(),
            },
            allow_private_network: true,
            extra_ca_pem: Some(h.pki.ca_cert_pem.clone()),
        },
    }
}

#[tokio::test]
async fn setup_custom_account_authenticates_both_servers_and_stores_no_secrets() {
    let h = harness!(Profile::full());
    let request = CreateAccountRequest::ImapSmtp(account(&h, Some("custom"), PASSWORD));
    let setup = h.factory.setup(&request, &setup_context()).await.unwrap();
    let config_text = setup.config.to_string();
    assert!(!config_text.contains(PASSWORD));
    let config = ImapSmtpConfig::from_json(&setup.config).unwrap();
    assert_eq!(config.username, USER);
    assert_eq!(config.preset_id.as_deref(), Some("custom"));
    assert!(config.allow_private_network);
    assert!(config.extra_ca_pem.is_some());
    assert_eq!(setup.credentials.expose()["password"], PASSWORD);
    assert_eq!(setup.email_address, USER);
    // Authenticated on both, sent nothing.
    assert_eq!(h.fakes.imap_auth_log(&h.imap).await.unwrap().len(), 1);
    assert_eq!(h.fakes.smtp_auth_log(&h.smtp).await.unwrap().len(), 1);
    assert!(h.sent_envelopes().await.is_empty());
    // The persisted pair builds a working adapter.
    let adapter = h
        .factory
        .create_adapter(offtray_contracts::provider::AdapterContext {
            config: setup.config.clone(),
            credentials: setup.credentials.clone(),
            ..h.context(&config, PASSWORD)
        })
        .unwrap();
    adapter.connect(&cancel()).await.unwrap();
    h.finish().await;
}

#[tokio::test]
async fn setup_matrix() {
    let h = harness!(Profile::full());
    let ctx = setup_context();
    let fail = |req: ImapSmtpAccountRequest| {
        let f = &h.factory;
        let ctx = &ctx;
        async move {
            f.setup(&CreateAccountRequest::ImapSmtp(req), ctx)
                .await
                .unwrap_err()
        }
    };
    // Wrong password: auth.
    assert_eq!(
        fail(account(&h, Some("custom"), "wrong")).await.category,
        ErrorCategory::Auth
    );
    // Public preset: private network and extra CA are forbidden.
    let e = fail(account(&h, Some("fastmail"), PASSWORD)).await;
    assert_eq!(e.category, ErrorCategory::Permanent);
    assert_eq!(e.diagnostic.as_deref(), Some("setup:preset-overrides"));
    // Public preset forces its hosts: our resolver maps them to loopback,
    // which the policy refuses before any connection.
    h.resolver.overrides.lock().unwrap().insert(
        "imap.fastmail.com".to_owned(),
        vec!["127.0.0.1".parse().unwrap()],
    );
    let mut req = account(&h, Some("fastmail"), PASSWORD);
    req.settings.allow_private_network = false;
    req.settings.extra_ca_pem = None;
    let e = fail(req).await;
    assert_eq!(e.diagnostic.as_deref(), Some("policy:address-loopback"));
    // Unknown preset.
    assert_eq!(
        fail(account(&h, Some("nope"), PASSWORD))
            .await
            .diagnostic
            .as_deref(),
        Some("setup:preset")
    );
    // Custom without private-network approval: policy refuses loopback/ports.
    let mut req = account(&h, None, PASSWORD);
    req.settings.allow_private_network = false;
    assert!(fail(req).await.diagnostic.unwrap().starts_with("policy:"));
    // Custom with an empty host.
    let mut req = account(&h, None, PASSWORD);
    req.settings.imap.host = " ".to_owned();
    assert_eq!(fail(req).await.category, ErrorCategory::Permanent);
    // Invalid extra CA.
    let mut req = account(&h, None, PASSWORD);
    req.settings.extra_ca_pem = Some("not a certificate".to_owned());
    assert_eq!(
        fail(req).await.diagnostic.as_deref(),
        Some("setup:extra-ca")
    );
    // Not an IMAP request.
    let e = h
        .factory
        .setup(
            &CreateAccountRequest::Mock(MockAccountRequest {
                display_name: None,
                dataset: offtray_contracts::api::MockDataset::default(),
            }),
            &ctx,
        )
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Permanent);
    // Only the wrong-password attempt reached authentication.
    assert!(
        h.fakes
            .imap_auth_log(&h.imap)
            .await
            .unwrap()
            .iter()
            .all(|a| !a.success)
    );
    h.finish().await;
}

#[tokio::test]
async fn public_presets_never_get_the_private_network_exception_at_runtime() {
    let h = harness!(Profile::full());
    // A tampered config: a public preset with private-network approval and
    // the fakes' endpoints. The preset's own servers are used, and its
    // name resolving to loopback is refused.
    h.resolver.overrides.lock().unwrap().insert(
        "imap.fastmail.com".to_owned(),
        vec!["127.0.0.1".parse().unwrap()],
    );
    let mut config = h.config();
    config.preset_id = Some("fastmail".to_owned());
    let adapter = h.adapter_with(&config, PASSWORD);
    let err = adapter.connect(&cancel()).await.unwrap_err();
    assert_eq!(err.category, ErrorCategory::Permanent);
    assert_eq!(err.diagnostic.as_deref(), Some("policy:address-loopback"));
    assert_eq!(
        h.fakes.imap_stats(&h.imap).await.unwrap().connection_count,
        0
    );
    h.finish().await;
}

#[test]
fn create_adapter_validates_config_and_credentials() {
    let factory = ImapSmtpProviderFactory::new();
    let resolver: Arc<dyn Resolver> = Arc::new(TestResolver::default());
    drop(resolver);
    let config = serde_json::json!({
        "version": 1,
        "imap": { "host": "imap.example.test", "port": 993, "security": "tls" },
        "smtp": { "host": "smtp.example.test", "port": 465, "security": "tls" },
        "username": USER,
        "emailAddress": USER,
        "displayName": "Test User",
        "presetId": "custom",
        "allowPrivateNetwork": false,
        "extraCaPem": null
    });
    let ctx = |config: serde_json::Value, creds: serde_json::Value| {
        offtray_contracts::provider::AdapterContext {
            account_alias: "a".to_owned(),
            config,
            credentials: SecretJson::new(creds),
            credential_sink: Arc::new(Sink),
            state: Arc::new(State),
            clock: Arc::new(SystemClock),
        }
    };
    let ok = factory
        .create_adapter(ctx(config.clone(), serde_json::json!({ "password": "pw" })))
        .unwrap();
    assert_eq!(
        ok.kind(),
        offtray_contracts::capabilities::ProviderKind::ImapSmtp
    );
    assert!(!ok.capabilities().r#move);
    let mut extra = config.clone();
    extra["unexpected"] = serde_json::json!(1);
    assert!(
        factory
            .create_adapter(ctx(extra, serde_json::json!({ "password": "pw" })))
            .is_err()
    );
    let mut bad_ca = config.clone();
    bad_ca["extraCaPem"] = serde_json::json!("nope");
    assert!(
        factory
            .create_adapter(ctx(bad_ca, serde_json::json!({ "password": "pw" })))
            .is_err()
    );
    for creds in [
        serde_json::json!({}),
        serde_json::json!({ "password": "" }),
        serde_json::json!({ "password": "a\r\nb" }),
    ] {
        let err = factory
            .create_adapter(ctx(config.clone(), creds))
            .unwrap_err();
        assert_eq!(err.category, ErrorCategory::Permanent);
    }
}

#[derive(Debug)]
struct Sink;
#[async_trait]
impl offtray_contracts::provider::CredentialSink for Sink {
    async fn save(&self, _: SecretJson) -> Result<(), offtray_contracts::provider::ProviderError> {
        Ok(())
    }
}
#[derive(Debug)]
struct State;
#[async_trait]
impl offtray_contracts::provider::AdapterStateStore for State {
    async fn load(&self) -> Result<Option<String>, offtray_contracts::provider::ProviderError> {
        Ok(None)
    }
    async fn save(&self, _: String) -> Result<(), offtray_contracts::provider::ProviderError> {
        Ok(())
    }
}
