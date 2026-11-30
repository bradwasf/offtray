//! Host/Origin guards, forwarded headers, cookies and host configuration
//! (port of the legacy `guards.test.ts` plus host-config validation).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::IpAddr;
use std::time::Duration;

use offtray_contracts::api::{ListenInfo, ListenTls};
use offtray_contracts::{SESSION_COOKIE, SESSION_COOKIE_SECURE};
use offtray_security::cookies::{
    build_cleared_session_cookie, build_session_cookie, read_session_cookie, session_cookie_name,
};
use offtray_security::guards::{
    ForwardedHeaders, ForwardedProto, GuardRejection, HeaderInput, HostMatch, HostPolicy,
    OriginRule, TrustedProxies, decide_forwarded,
};
use offtray_security::host_config::{
    HostConfigError, ValidatedHostConfig, parse_https_origin, rp_id_change_invalidates_passkeys,
    validate_host_config,
};

const PORT: u16 = 48123;

fn loopback() -> HostPolicy {
    HostPolicy::loopback_only(PORT).unwrap()
}

fn hosted() -> HostPolicy {
    let cfg =
        validate_host_config(&["https://mail.example.com".into()], Some("example.com")).unwrap();
    HostPolicy::new(PORT, &cfg).unwrap()
}

fn host(p: &HostPolicy, v: &str) -> Result<HostMatch, GuardRejection> {
    p.check_host(HeaderInput::Single(v))
}

/* -------------------------------------------------------------------- Host */

#[test]
fn host_allowlist_accepts_exact_loopback_forms() {
    for h in [
        "127.0.0.1:48123",
        "localhost:48123",
        "LOCALHOST:48123",
        "LocalHost:48123",
    ] {
        assert_eq!(host(&loopback(), h), Ok(HostMatch::Loopback), "{h}");
    }
}

#[test]
fn host_allowlist_rejects_rebinding_and_spelling_tricks() {
    let rejected = [
        "",
        "127.0.0.1",
        "localhost",
        "127.0.0.1:48124",
        "127.0.0.1:048123",
        "localhost.:48123",
        "localhost..:48123",
        "127.0.0.1.:48123",
        "user@127.0.0.1:48123",
        "user:pass@localhost:48123",
        "[::1]:48123",
        "[::ffff:127.0.0.1]:48123",
        "[0:0:0:0:0:0:0:1]:48123",
        "127.1:48123",
        "127.0.1:48123",
        "0x7f.0.0.1:48123",
        "0177.0.0.1:48123",
        "2130706433:48123",
        "0.0.0.0:48123",
        "127.0.0.2:48123",
        "attacker.example.com:48123",
        "localhost.example.com:48123",
        "127.0.0.1.nip.io:48123",
        "localhost:48123.example.com",
        "127.0.0.1:48123 ",
        " 127.0.0.1:48123",
        "127.0.0.1:48123,evil.test",
        "127.0.0.1:48123/path",
        "127.0.0.1:48123#",
        "localhost\t:48123",
        "locaլhost:48123",
        "mail.example.com",
    ];
    for h in rejected {
        assert!(host(&loopback(), h).is_err(), "accepted {h:?}");
    }
    assert_eq!(
        loopback().check_host(HeaderInput::Absent),
        Err(GuardRejection::HostMissing)
    );
    assert_eq!(
        loopback().check_host(HeaderInput::Multiple),
        Err(GuardRejection::HostMultiple)
    );
    assert_eq!(
        loopback().check_host(HeaderInput::Invalid),
        Err(GuardRejection::HostInvalid)
    );
    assert_eq!(
        HeaderInput::from_values([Some("127.0.0.1:48123"), Some("127.0.0.1:48123")]),
        HeaderInput::Multiple
    );
    assert_eq!(HeaderInput::from_values([None]), HeaderInput::Invalid);
    assert_eq!(
        HeaderInput::from_values(Vec::<Option<&str>>::new()),
        HeaderInput::Absent
    );
    assert!(GuardRejection::HostNotAllowed.is_host());
    assert!(!GuardRejection::OriginMismatch.is_host());
}

#[test]
fn host_allowlist_accepts_registered_origins_exactly() {
    let p = hosted();
    assert_eq!(host(&p, "mail.example.com"), Ok(HostMatch::Registered));
    assert_eq!(host(&p, "MAIL.EXAMPLE.COM"), Ok(HostMatch::Registered));
    assert_eq!(host(&p, "mail.example.com:443"), Ok(HostMatch::Registered));
    assert!(HostMatch::Registered.secure());
    assert!(!HostMatch::Loopback.secure());
    for bad in [
        "mail.example.com.",
        "mail.example.com:8443",
        "evil.mail.example.com",
        "example.com",
        "mail.example.com:80",
    ] {
        assert!(host(&p, bad).is_err(), "{bad}");
    }
    // A non-default port is the only accepted form.
    let cfg = validate_host_config(&["https://mail.example.com:8443".into()], None).unwrap();
    let p = HostPolicy::new(PORT, &cfg).unwrap();
    assert!(host(&p, "mail.example.com:8443").is_ok());
    assert!(host(&p, "mail.example.com").is_err());
}

#[test]
fn port_80_accepts_the_portless_loopback_host() {
    let p = HostPolicy::loopback_only(80).unwrap();
    assert!(host(&p, "127.0.0.1").is_ok());
    assert!(host(&p, "127.0.0.1:80").is_ok());
    assert!(p.is_allowed_origin("http://127.0.0.1"));
    assert!(HostPolicy::loopback_only(0).is_err());
}

/* ------------------------------------------------------------------ Origin */

fn origin(
    p: &HostPolicy,
    rule: OriginRule,
    o: Option<&str>,
    site: Option<&str>,
) -> Result<(), GuardRejection> {
    p.check_origin(
        rule,
        HeaderInput::from_option(o),
        HeaderInput::from_option(site),
    )
}

#[test]
fn rule_selection() {
    assert_eq!(OriginRule::for_request("GET", false), OriginRule::SafeRead);
    assert_eq!(OriginRule::for_request("head", false), OriginRule::SafeRead);
    assert_eq!(
        OriginRule::for_request("GET", true),
        OriginRule::EventStream
    );
    for m in [
        "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "post", "CONNECT",
    ] {
        assert_eq!(
            OriginRule::for_request(m, false),
            OriginRule::StateChanging,
            "{m}"
        );
    }
}

#[test]
fn state_changing_requests_need_an_exact_allowed_origin() {
    let p = loopback();
    let sc = OriginRule::StateChanging;
    assert_eq!(origin(&p, sc, Some("http://127.0.0.1:48123"), None), Ok(()));
    assert_eq!(origin(&p, sc, Some("http://localhost:48123"), None), Ok(()));
    let bad = [
        (None, GuardRejection::OriginMissing),
        (Some("null"), GuardRejection::OriginNull),
        (Some(""), GuardRejection::OriginMismatch),
        (
            Some("http://127.0.0.1:48124"),
            GuardRejection::OriginMismatch,
        ),
        (Some("http://127.0.0.1"), GuardRejection::OriginMismatch),
        (
            Some("https://127.0.0.1:48123"),
            GuardRejection::OriginMismatch,
        ),
        (
            Some("http://127.0.0.1:48123/"),
            GuardRejection::OriginMismatch,
        ),
        (
            Some("HTTP://127.0.0.1:48123"),
            GuardRejection::OriginMismatch,
        ),
        (
            Some("http://LOCALHOST:48123"),
            GuardRejection::OriginMismatch,
        ),
        (
            Some("http://localhost.:48123"),
            GuardRejection::OriginMismatch,
        ),
        (Some("http://evil.test"), GuardRejection::OriginMismatch),
        (
            Some("http://127.0.0.1:48123.evil.test"),
            GuardRejection::OriginMismatch,
        ),
        (Some("http://[::1]:48123"), GuardRejection::OriginMismatch),
    ];
    for (o, want) in bad {
        assert_eq!(origin(&p, sc, o, None), Err(want), "{o:?}");
    }
    assert_eq!(
        p.check_origin(sc, HeaderInput::Multiple, HeaderInput::Absent),
        Err(GuardRejection::HeaderMultiple)
    );
}

#[test]
fn state_changing_requests_marked_cross_or_same_site_are_rejected() {
    let p = loopback();
    let good = Some("http://127.0.0.1:48123");
    let sc = OriginRule::StateChanging;
    assert_eq!(origin(&p, sc, good, Some("same-origin")), Ok(()));
    assert_eq!(origin(&p, sc, good, Some("Same-Origin")), Ok(()));
    for site in ["same-site", "cross-site", "none", "bogus"] {
        assert_eq!(
            origin(&p, sc, good, Some(site)),
            Err(GuardRejection::FetchSiteRejected),
            "{site}"
        );
    }
}

#[test]
fn same_origin_get_navigation_may_omit_origin_but_cross_origin_reads_fail() {
    let p = loopback();
    let r = OriginRule::SafeRead;
    assert_eq!(
        origin(&p, r, None, None),
        Ok(()),
        "non-browser client or old browser"
    );
    assert_eq!(
        origin(&p, r, None, Some("none")),
        Ok(()),
        "typed URL / bookmark"
    );
    assert_eq!(origin(&p, r, None, Some("same-origin")), Ok(()));
    assert_eq!(origin(&p, r, Some("http://127.0.0.1:48123"), None), Ok(()));
    assert_eq!(
        origin(&p, r, Some("http://evil.test"), None),
        Err(GuardRejection::OriginMismatch)
    );
    assert_eq!(
        origin(&p, r, Some("null"), None),
        Err(GuardRejection::OriginNull)
    );
    assert_eq!(
        origin(&p, r, None, Some("cross-site")),
        Err(GuardRejection::FetchSiteRejected)
    );
    assert_eq!(
        origin(&p, r, None, Some("same-site")),
        Err(GuardRejection::FetchSiteRejected)
    );
    assert_eq!(
        p.check_origin(r, HeaderInput::Multiple, HeaderInput::Absent),
        Err(GuardRejection::HeaderMultiple)
    );
}

#[test]
fn event_stream_needs_origin_or_same_origin_fetch_metadata() {
    let p = loopback();
    let e = OriginRule::EventStream;
    assert_eq!(
        origin(&p, e, None, Some("same-origin")),
        Ok(()),
        "same-origin EventSource"
    );
    assert_eq!(origin(&p, e, Some("http://localhost:48123"), None), Ok(()));
    assert_eq!(
        origin(&p, e, Some("http://localhost:48123"), Some("same-origin")),
        Ok(())
    );
    assert_eq!(
        origin(&p, e, None, None),
        Err(GuardRejection::OriginMissing)
    );
    assert_eq!(
        origin(&p, e, None, Some("none")),
        Err(GuardRejection::FetchSiteRejected)
    );
    assert_eq!(
        origin(&p, e, None, Some("same-site")),
        Err(GuardRejection::FetchSiteRejected)
    );
    assert_eq!(
        origin(&p, e, Some("null"), Some("same-origin")),
        Err(GuardRejection::OriginNull)
    );
    assert_eq!(
        origin(&p, e, Some("http://evil.test"), None),
        Err(GuardRejection::OriginMismatch)
    );
}

#[test]
fn registered_https_origins_are_allowed_only_as_https() {
    let p = hosted();
    let sc = OriginRule::StateChanging;
    assert_eq!(
        origin(&p, sc, Some("https://mail.example.com"), None),
        Ok(())
    );
    assert!(origin(&p, sc, Some("http://mail.example.com"), None).is_err());
    assert!(origin(&p, sc, Some("https://mail.example.com:443"), None).is_err());
    assert!(origin(&p, sc, Some("https://evil.example.com"), None).is_err());
    assert_eq!(
        origin(&p, sc, Some("http://127.0.0.1:48123"), None),
        Ok(()),
        "loopback stays allowed"
    );
}

/* --------------------------------------------------------------- forwarded */

#[test]
fn forwarded_headers_are_ignored_without_a_trusted_proxy() {
    let lines = ["198.51.100.7, 10.0.0.2"];
    let h = ForwardedHeaders {
        forwarded_for: &lines,
        forwarded_proto: &["https"],
        forwarded_host: &["mail.example.com"],
    };
    let peer: IpAddr = "127.0.0.1".parse().unwrap();
    let d = decide_forwarded(peer, &h, &TrustedProxies::none());
    assert!(!d.trusted);
    assert_eq!(d.client_address, peer);
    assert_eq!(d.protocol, None);
    assert_eq!(d.host, None);
    let other: IpAddr = "192.0.2.9".parse().unwrap();
    let d = decide_forwarded(
        other,
        &h,
        &TrustedProxies::new(["10.0.0.2".parse().unwrap()]),
    );
    assert!(!d.trusted);
    assert_eq!(d.client_address, other);
}

#[test]
fn forwarded_headers_from_a_trusted_proxy_use_the_right_most_untrusted_hop() {
    let lines = ["198.51.100.7, 10.0.0.2"];
    let h = ForwardedHeaders {
        forwarded_for: &lines,
        forwarded_proto: &["https"],
        forwarded_host: &["MAIL.example.com"],
    };
    let trusted = TrustedProxies::new(["10.0.0.1".parse().unwrap(), "10.0.0.2".parse().unwrap()]);
    let d = decide_forwarded("::ffff:10.0.0.1".parse().unwrap(), &h, &trusted);
    assert!(d.trusted);
    assert_eq!(d.client_address, "198.51.100.7".parse::<IpAddr>().unwrap());
    assert_eq!(d.protocol, Some(ForwardedProto::Https));
    assert_eq!(d.host.as_deref(), Some("mail.example.com"));
}

#[test]
fn a_spoofed_left_most_forwarded_entry_does_not_win() {
    let lines = ["127.0.0.1", "203.0.113.5"];
    let h = ForwardedHeaders {
        forwarded_for: &lines,
        ..ForwardedHeaders::default()
    };
    let trusted = TrustedProxies::new(["10.0.0.1".parse().unwrap()]);
    let d = decide_forwarded("10.0.0.1".parse().unwrap(), &h, &trusted);
    assert_eq!(d.client_address, "203.0.113.5".parse::<IpAddr>().unwrap());
    // Garbage stops the walk at the last good hop (the proxy itself here).
    let lines = ["not-an-ip"];
    let h = ForwardedHeaders {
        forwarded_for: &lines,
        forwarded_proto: &["gopher"],
        forwarded_host: &["evil host"],
    };
    let d = decide_forwarded("10.0.0.1".parse().unwrap(), &h, &trusted);
    assert_eq!(d.client_address, "10.0.0.1".parse::<IpAddr>().unwrap());
    assert_eq!(d.protocol, None);
    assert_eq!(d.host, None);
}

/* ----------------------------------------------------------------- cookies */

#[test]
fn loopback_cookie_is_httponly_strict_path_root_without_secure() {
    assert_eq!(SESSION_COOKIE, "offtray_session");
    let c = build_session_cookie("abc_DEF-123", false, None).unwrap();
    assert_eq!(
        c.expose(),
        "offtray_session=abc_DEF-123; Path=/; HttpOnly; SameSite=Strict"
    );
    assert!(!format!("{c:?}").contains("abc_DEF"));
}

#[test]
fn https_cookie_uses_host_prefix_and_secure_without_domain() {
    let c = build_session_cookie("abc", true, Some(Duration::from_secs(3600))).unwrap();
    assert_eq!(
        c.expose(),
        "__Host-offtray_session=abc; Path=/; HttpOnly; SameSite=Strict; Secure; Max-Age=3600"
    );
    assert!(!c.expose().to_ascii_lowercase().contains("domain"));
    assert_eq!(session_cookie_name(true), SESSION_COOKIE_SECURE);
}

#[test]
fn cookie_values_are_checked_and_clearing_works() {
    assert!(build_session_cookie("a; Domain=evil.test", false, None).is_err());
    assert!(build_session_cookie("", false, None).is_err());
    assert!(build_session_cookie(&"a".repeat(513), false, None).is_err());
    assert_eq!(
        build_cleared_session_cookie(true),
        "__Host-offtray_session=; Path=/; HttpOnly; SameSite=Strict; Secure; Max-Age=0"
    );
    assert!(build_cleared_session_cookie(false).ends_with("Max-Age=0"));
}

#[test]
fn reads_the_cookie_and_refuses_duplicates() {
    let read = |h: &[&str], secure| read_session_cookie(h, secure).map(|s| s.expose().to_owned());
    assert_eq!(
        read(&["a=1; offtray_session=tok_1; b=2"], false).as_deref(),
        Some("tok_1")
    );
    assert_eq!(
        read(&["offtray_session=tok_1; offtray_session=tok_2"], false),
        None
    );
    assert_eq!(
        read(&["offtray_session=tok_1", "offtray_session=tok_2"], false),
        None,
        "split over lines"
    );
    assert_eq!(
        read(&["a=1", "offtray_session=tok_3"], false).as_deref(),
        Some("tok_3")
    );
    assert_eq!(
        read(&["__Host-offtray_session=tok"], true).as_deref(),
        Some("tok")
    );
    assert_eq!(read(&["offtray_session=tok"], true), None);
    assert_eq!(read(&["__Host-offtray_session=tok"], false), None);
    assert_eq!(read(&["offtray_session=bad value"], false), None);
    assert_eq!(read(&["offtray_session="], false), None);
    assert_eq!(read(&[], false), None);
    let huge = format!("x={}; offtray_session=tok", "a".repeat(9000));
    assert_eq!(read(&[huge.as_str()], false), None);
}

/* ------------------------------------------------------------- host config */

#[test]
fn host_config_accepts_and_normalises_https_origins() {
    let cfg = validate_host_config(
        &[
            "https://Mail.Example.com/".into(),
            "https://mail.example.com:8443".into(),
            "https://box.tail1234.ts.net:443".into(),
            "https://192.0.2.10:9443".into(),
        ],
        None,
    )
    .unwrap();
    let origins: Vec<&str> = cfg
        .origins()
        .iter()
        .map(offtray_security::host_config::RegisteredOrigin::as_str)
        .collect();
    assert_eq!(
        origins,
        [
            "https://mail.example.com",
            "https://mail.example.com:8443",
            "https://box.tail1234.ts.net",
            "https://192.0.2.10:9443"
        ]
    );
    assert!(!cfg.passkeys_available());
    let contract = cfg.to_contract(ListenInfo {
        loopback_only: true,
        port: 48123,
        tls: ListenTls::None,
    });
    assert_eq!(contract.origins.len(), 4);
    assert_eq!(ValidatedHostConfig::from_contract(&contract).unwrap(), cfg);
}

#[test]
fn host_config_rejects_non_https_paths_credentials_and_tricks() {
    let bad = [
        "http://mail.example.com",
        "ftp://mail.example.com",
        "mail.example.com",
        "https://",
        "https://user@mail.example.com",
        "https://user:pw@mail.example.com",
        "https://mail.example.com/app",
        "https://mail.example.com//",
        "https://mail.example.com?x=1",
        "https://mail.example.com#f",
        "https://mail.example.com.",
        "https://mail..example.com",
        "https://-mail.example.com",
        "https://mail_x.example.com",
        "https://[::1]",
        "https://[2001:db8::1]:8443",
        "https://mail.example.com:0",
        "https://mail.example.com:65536",
        "https://mail.example.com:08443",
        "https://mail.example.com:",
        "https://mail.example.com:443:443",
        "https://mail.example.com\\@evil.test",
        "https://mail.example.com%2f",
        "https://ex ample.com",
        "https://müller.example",
        "https://localhost",
        "https://app.localhost",
        "https://127.0.0.1",
        "https://127.1",
        "https://0x7f.0.0.1",
        "https://1.2.3",
        "https://256.1.1.1",
        "https://01.2.3.4",
        " https://mail.example.com",
    ];
    for b in bad {
        assert!(parse_https_origin(b).is_err(), "accepted {b:?}");
        assert!(matches!(
            validate_host_config(&[b.to_owned()], None),
            Err(HostConfigError::InvalidOrigin { index: 0, .. })
        ));
    }
    let nine: Vec<String> = (0..9)
        .map(|i| format!("https://h{i}.example.com"))
        .collect();
    assert_eq!(
        validate_host_config(&nine, None),
        Err(HostConfigError::TooManyOrigins)
    );
    let dup = vec![
        "https://a.example.com".into(),
        "https://A.example.com/".into(),
    ];
    let e = validate_host_config(&dup, None).unwrap_err();
    assert_eq!(e, HostConfigError::DuplicateOrigin { index: 1 });
    assert_eq!(e.field(), "origins/1");
}

#[test]
fn rp_id_must_be_a_suffix_of_every_origin_host() {
    let origins = vec![
        "https://mail.example.com".into(),
        "https://example.com:8443".into(),
    ];
    let cfg = validate_host_config(&origins, Some("Example.com")).unwrap();
    assert_eq!(cfg.relying_party_id(), Some("example.com"));
    assert!(cfg.passkeys_available());
    let cfg = validate_host_config(
        &["https://mail.example.com".into()],
        Some("mail.example.com"),
    )
    .unwrap();
    assert!(cfg.passkeys_available());

    let e = validate_host_config(&origins, Some("mail.example.com")).unwrap_err();
    assert_eq!(e, HostConfigError::RpIdNotSuffix { index: 1 });
    assert_eq!(
        validate_host_config(&["https://evilexample.com".into()], Some("example.com")),
        Err(HostConfigError::RpIdNotSuffix { index: 0 })
    );
    assert_eq!(
        validate_host_config(&[], Some("example.com")),
        Err(HostConfigError::RpIdWithoutOrigins)
    );
    for bad in [
        "",
        "com",
        "example.com.",
        "https://example.com",
        "example.com:443",
        "192.0.2.10",
        "localhost",
        "ex ample.com",
        "*.example.com",
    ] {
        let e = validate_host_config(&["https://mail.example.com".into()], Some(bad)).unwrap_err();
        assert!(
            matches!(e, HostConfigError::InvalidRpId(_)),
            "{bad:?}: {e:?}"
        );
        assert_eq!(e.field(), "relyingPartyId");
    }
    let long = format!("{}.example.com", "a".repeat(250));
    assert!(validate_host_config(&["https://mail.example.com".into()], Some(&long)).is_err());
    // An IPv4 origin can never carry passkeys.
    assert!(validate_host_config(&["https://192.0.2.10".into()], Some("example.com")).is_err());
}

#[test]
fn changing_the_rp_id_invalidates_passkeys() {
    assert!(!rp_id_change_invalidates_passkeys(
        None,
        Some("example.com")
    ));
    assert!(!rp_id_change_invalidates_passkeys(
        Some("example.com"),
        Some("EXAMPLE.com")
    ));
    assert!(rp_id_change_invalidates_passkeys(
        Some("example.com"),
        Some("mail.example.com")
    ));
    assert!(rp_id_change_invalidates_passkeys(Some("example.com"), None));
}
