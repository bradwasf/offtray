//! Golden JSON lines: exact wire compatibility with `desktop-ipc.ts`,
//! malformed, oversized and unknown input.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::naive_bytecount
)]

use offtray_ipc::*;

fn server(line: &str) -> Result<Decoded<ServerToShell>, DecodeError> {
    decode_line::<ServerToShell>(line.as_bytes())
}

fn shell(line: &str) -> Result<Decoded<ShellToServer>, DecodeError> {
    decode_line::<ShellToServer>(line.as_bytes())
}

fn web(line: &str) -> Result<Decoded<WebToShell>, DecodeError> {
    decode_line::<WebToShell>(line.as_bytes())
}

fn ok_server(line: &str) -> ServerToShell {
    match server(line) {
        Ok(Decoded::Message(m)) => m,
        other => panic!("{line}: {other:?}"),
    }
}

fn encoded(message: &impl serde::Serialize) -> String {
    let bytes = encode_line(message).unwrap();
    assert_eq!(bytes.last(), Some(&b'\n'));
    assert_eq!(bytes.iter().filter(|b| **b == b'\n').count(), 1);
    String::from_utf8(bytes).unwrap()
}

const KEY_A: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
const KEY_B: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=";
const SECRET: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn init() -> ShellToServer {
    ShellToServer::Init(Init {
        protocol: PROTOCOL_VERSION,
        data_dir: NonEmptyString::new("/tmp/data\nx").unwrap(),
        web_root: NonEmptyString::new("embedded").unwrap(),
        database_key: Base64Key::new(KEY_A).unwrap(),
        blob_key: Base64Key::new(KEY_B).unwrap(),
        bootstrap_secret: BootstrapSecret::new(SECRET).unwrap(),
        preferred_port: 0,
        demo: true,
    })
}

#[test]
fn encodes_shell_messages_exactly() {
    assert_eq!(
        encoded(&init()),
        format!(
            "{{\"type\":\"init\",\"protocol\":1,\"dataDir\":\"/tmp/data\\nx\",\"webRoot\":\"embedded\",\"databaseKey\":\"{KEY_A}\",\"blobKey\":\"{KEY_B}\",\"bootstrapSecret\":\"{SECRET}\",\"preferredPort\":0,\"demo\":true}}\n"
        )
    );
    let none = ShellToServer::SecretResult(SecretResult {
        id: RequestId::new(3).unwrap(),
        ok: true,
        value: None,
    });
    assert_eq!(
        encoded(&none),
        "{\"type\":\"secret.result\",\"id\":3,\"ok\":true,\"value\":null}\n"
    );
    let some = ShellToServer::SecretResult(SecretResult {
        id: RequestId::new(4).unwrap(),
        ok: true,
        value: Some(RedactedString::new("s\"\n\u{2028}")),
    });
    assert_eq!(
        encoded(&some),
        "{\"type\":\"secret.result\",\"id\":4,\"ok\":true,\"value\":\"s\\\"\\n\u{2028}\"}\n"
    );
    assert_eq!(
        encoded(&ShellToServer::Shutdown),
        "{\"type\":\"shutdown\"}\n"
    );
}

#[test]
fn shell_messages_round_trip() {
    for m in [init(), ShellToServer::Shutdown] {
        let line = encoded(&m);
        assert_eq!(
            decode_line::<ShellToServer>(line.as_bytes()),
            Ok(Decoded::Message(m))
        );
    }
}

#[test]
fn init_matches_contract_bounds() {
    let base = |patch: &str| {
        format!(
            "{{\"type\":\"init\",\"protocol\":1,\"dataDir\":\"/d\",\"webRoot\":\"/w\",\"databaseKey\":\"{KEY_A}\",\"blobKey\":\"{KEY_B}\",\"bootstrapSecret\":\"{SECRET}\",\"preferredPort\":0,\"demo\":false{patch}}}"
        )
    };
    assert!(matches!(shell(&base("")), Ok(Decoded::Message(_))));
    // Unknown keys are stripped, like zod.
    assert!(matches!(
        shell(&base(",\"extra\":1")),
        Ok(Decoded::Message(_))
    ));
    let invalid = [
        ",\"protocol\":2",
        ",\"dataDir\":\"\"",
        ",\"webRoot\":\"\"",
        ",\"databaseKey\":\"short\"",
        ",\"databaseKey\":\"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA===\"",
        ",\"databaseKey\":\"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA!=\"",
        ",\"blobKey\":\"\"",
        ",\"bootstrapSecret\":\"tooshort\"",
        ",\"preferredPort\":-1",
        ",\"preferredPort\":65536",
        ",\"preferredPort\":1.5",
        ",\"preferredPort\":\"80\"",
        ",\"demo\":\"yes\"",
    ];
    for patch in invalid {
        assert_eq!(
            shell(&base(patch)),
            Err(DecodeError::Invalid {
                message_type: "init"
            }),
            "{patch}"
        );
    }
    // blobKey is required (protocol addition).
    let without_blob = base("").replace(&format!(",\"blobKey\":\"{KEY_B}\""), "");
    assert_eq!(
        shell(&without_blob),
        Err(DecodeError::Invalid {
            message_type: "init"
        })
    );
    // 3.0 is an integer to zod; accept it the same way.
    assert!(matches!(
        shell(&base(",\"preferredPort\":3.0")),
        Ok(Decoded::Message(_))
    ));
    // base64url and 88-character keys are allowed by the contract regex.
    let long_key = "A".repeat(88);
    assert!(matches!(
        shell(&base(&format!(",\"databaseKey\":\"{long_key}\""))),
        Ok(Decoded::Message(_))
    ));
}

#[test]
fn secret_result_value_key_is_required() {
    assert!(matches!(
        shell(r#"{"type":"secret.result","id":1,"ok":true,"value":null}"#),
        Ok(Decoded::Message(_))
    ));
    assert_eq!(
        shell(r#"{"type":"secret.result","id":1,"ok":true}"#),
        Err(DecodeError::Invalid {
            message_type: "secret.result"
        })
    );
}

#[test]
fn decodes_server_messages() {
    let ready = ok_server(
        r#"{"type":"ready","protocol":1,"port":4100,"origin":"http://127.0.0.1:4100","serverVersion":"1.2.3"}"#,
    );
    let ServerToShell::Ready(r) = ready else {
        panic!()
    };
    assert_eq!(
        (r.port, r.origin.as_str(), r.server_version.as_str()),
        (4100, "http://127.0.0.1:4100", "1.2.3")
    );
    assert_eq!(
        ok_server(r#"{"type":"fatal","code":"migration_failed","message":"m"}"#),
        ServerToShell::Fatal(Fatal {
            code: FatalCode::MigrationFailed,
            message: "m".into()
        })
    );
    let ServerToShell::SecretGet(g) = ok_server(r#"{"type":"secret.get","id":7,"key":"gmail/a1"}"#)
    else {
        panic!()
    };
    assert_eq!((g.id.get(), g.key.as_str()), (7, "gmail/a1"));
    let ServerToShell::SecretSet(s) =
        ok_server(r#"{"type":"secret.set","id":8,"key":"k","value":"v"}"#)
    else {
        panic!()
    };
    assert_eq!(s.value.as_str(), "v");
    assert!(matches!(
        ok_server(r#"{"type":"secret.delete","id":9,"key":"k"}"#),
        ServerToShell::SecretDelete(_)
    ));
    assert_eq!(
        ok_server(r#"{"type":"badge","count":0}"#),
        ServerToShell::Badge(Badge { count: 0 })
    );
    for state in ActivityState::ALL {
        assert_eq!(
            ok_server(&format!(
                "{{\"type\":\"activity\",\"state\":\"{}\"}}",
                state.as_str()
            )),
            ServerToShell::Activity(Activity { state })
        );
    }
    assert!(matches!(
        ok_server(r#"{"type":"notify","title":"t","body":""}"#),
        ServerToShell::Notify(_)
    ));
    // Extra fields are ignored, as zod does by default.
    assert_eq!(
        ok_server(r#"{"type":"badge","count":2,"extra":true}"#),
        ServerToShell::Badge(Badge { count: 2 })
    );
    // CRLF and a trailing newline are tolerated.
    assert!(server("{\"type\":\"badge\",\"count\":1}\r\n").is_ok());
    for code in FatalCode::ALL {
        let line = format!(
            "{{\"type\":\"fatal\",\"code\":\"{}\",\"message\":\"\"}}",
            code.as_str()
        );
        assert!(matches!(server(&line), Ok(Decoded::Message(_))), "{line}");
    }
}

#[test]
fn server_messages_round_trip() {
    let lines = [
        r#"{"type":"ready","protocol":1,"port":4100,"origin":"http://127.0.0.1:4100","serverVersion":"1.2.3"}"#,
        r#"{"type":"fatal","code":"port_unavailable","message":"busy"}"#,
        r#"{"type":"secret.get","id":7,"key":"gmail/a1"}"#,
        r#"{"type":"secret.set","id":8,"key":"k","value":"v"}"#,
        r#"{"type":"secret.delete","id":9,"key":"k"}"#,
        r#"{"type":"activity","state":"idle"}"#,
        r#"{"type":"activity","state":"syncing"}"#,
        r#"{"type":"activity","state":"attention"}"#,
        r#"{"type":"badge","count":12}"#,
        r#"{"type":"notify","title":"t","body":"b"}"#,
    ];
    for line in lines {
        let m = ok_server(line);
        assert_eq!(encoded(&m).trim_end(), line);
    }
}

#[test]
fn unknown_types_are_reported_not_rejected() {
    assert_eq!(
        server(r#"{"type":"future.thing","x":1}"#).map(|d| match d {
            Decoded::Unknown(u) => u.as_str().to_owned(),
            Decoded::Message(_) => String::new(),
        }),
        Ok("future.thing".into())
    );
    let long = "z".repeat(500);
    let Ok(Decoded::Unknown(u)) = server(&format!(r#"{{"type":"{long}"}}"#)) else {
        panic!()
    };
    assert_eq!(u.as_str().len(), 64);
    let Ok(Decoded::Unknown(u)) = server(r#"{"type":"a\nb\u001b[31m"}"#) else {
        panic!()
    };
    assert_eq!(u.as_str(), "a?b??31m");
    // Shell-only types are unknown to the shell and vice versa.
    assert!(matches!(
        server(r#"{"type":"init"}"#),
        Ok(Decoded::Unknown(_))
    ));
    assert!(matches!(
        shell(r#"{"type":"badge","count":1}"#),
        Ok(Decoded::Unknown(_))
    ));
}

#[test]
fn malformed_lines() {
    let cases: [(&[u8], DecodeError); 11] = [
        (b"", DecodeError::NotJson),
        (b"not json", DecodeError::NotJson),
        (b"{\"type\":\"badge\"", DecodeError::NotJson),
        (b"{\"type\":\"badge\",}", DecodeError::NotJson),
        (b"[]", DecodeError::NotAnObject),
        (b"42", DecodeError::NotAnObject),
        (b"null", DecodeError::NotAnObject),
        (b"{\"no\":\"type\"}", DecodeError::MissingType),
        (b"{\"type\":5}", DecodeError::MissingType),
        (b"{\"type\":null}", DecodeError::MissingType),
        (&[0x7B, 0xFF, 0x7D], DecodeError::NotUtf8),
    ];
    for (line, expected) in cases {
        assert_eq!(
            decode_line::<ServerToShell>(line),
            Err(expected),
            "{}",
            String::from_utf8_lossy(line)
        );
    }
    let huge = format!(
        r#"{{"type":"notify","title":"{}","body":""}}"#,
        "x".repeat(MAX_LINE_BYTES)
    );
    assert_eq!(server(&huge), Err(DecodeError::Oversized));
}

#[test]
fn request_id_of_invalid_secret_requests() {
    let line = br#"{"type":"secret.get","id":12,"key":"Bad Key/../x"}"#;
    assert!(matches!(
        decode_line::<ServerToShell>(line),
        Err(DecodeError::Invalid {
            message_type: "secret.get"
        })
    ));
    assert_eq!(request_id_of(line).map(RequestId::get), Some(12));
    assert_eq!(request_id_of(br#"{"type":"secret.get","id":"12"}"#), None);
    assert_eq!(request_id_of(br#"{"type":"secret.get","id":1.5}"#), None);
    assert_eq!(request_id_of(b"not json"), None);
}

#[test]
fn invalid_fields() {
    let cases = [
        r#"{"type":"ready","protocol":2,"port":1,"origin":"http://127.0.0.1:1","serverVersion":"x"}"#,
        r#"{"type":"ready","protocol":1,"port":0,"origin":"http://127.0.0.1:1","serverVersion":"x"}"#,
        r#"{"type":"ready","protocol":1,"port":70000,"origin":"http://127.0.0.1:1","serverVersion":"x"}"#,
        r#"{"type":"ready","protocol":1,"port":"80","origin":"http://127.0.0.1:1","serverVersion":"x"}"#,
        r#"{"type":"ready","protocol":1,"port":80,"serverVersion":"x"}"#,
        r#"{"type":"ready","protocol":1,"port":80,"origin":"not a url","serverVersion":"x"}"#,
        r#"{"type":"fatal","code":"oops","message":"m"}"#,
        r#"{"type":"secret.get","id":1.5,"key":"k"}"#,
        r#"{"type":"secret.get","id":true,"key":"k"}"#,
        r#"{"type":"secret.get","id":"1","key":"k"}"#,
        r#"{"type":"secret.get","id":9007199254740992,"key":"k"}"#,
        r#"{"type":"secret.get","id":1,"key":"../etc"}"#,
        r#"{"type":"secret.get","id":1,"key":"UPPER"}"#,
        r#"{"type":"secret.delete","id":1,"key":""}"#,
        r#"{"type":"secret.set","id":1,"key":"k","value":null}"#,
        r#"{"type":"activity","state":"busy"}"#,
        r#"{"type":"activity","state":null}"#,
        r#"{"type":"activity"}"#,
        r#"{"type":"badge","count":-1}"#,
        r#"{"type":"badge","count":true}"#,
        r#"{"type":"notify","title":"t"}"#,
    ];
    for line in cases {
        assert!(
            matches!(server(line), Err(DecodeError::Invalid { .. })),
            "{line}: {:?}",
            server(line)
        );
    }
}

#[test]
fn length_limits_count_utf16_like_zod() {
    let ok_value = "a".repeat(65_536);
    assert!(
        server(&format!(
            r#"{{"type":"secret.set","id":1,"key":"k","value":"{ok_value}"}}"#
        ))
        .is_ok()
    );
    assert!(
        server(&format!(
            r#"{{"type":"secret.set","id":1,"key":"k","value":"{ok_value}a"}}"#
        ))
        .is_err()
    );
    // 60 emoji = 120 UTF-16 units (240 bytes): allowed; 61 is not.
    let emoji60 = "\u{1F600}".repeat(60);
    assert!(
        server(&format!(
            r#"{{"type":"notify","title":"{emoji60}","body":""}}"#
        ))
        .is_ok()
    );
    assert!(
        server(&format!(
            "{{\"type\":\"notify\",\"title\":\"{emoji60}\u{1F600}\",\"body\":\"\"}}"
        ))
        .is_err()
    );
    assert!(
        server(&format!(
            r#"{{"type":"notify","title":"","body":"{}"}}"#,
            "b".repeat(241)
        ))
        .is_err()
    );
}

#[test]
fn secret_key_matrix() {
    let valid = [
        "a".to_owned(),
        "0".into(),
        "gmail/account-1".into(),
        "imap.example.com/user_1".into(),
        "a/b/c".into(),
        format!("x{}", "y".repeat(127)),
    ];
    let invalid = [
        String::new(),
        "-a".into(),
        ".a".into(),
        "_a".into(),
        "/a".into(),
        "A".into(),
        "aB".into(),
        "a b".into(),
        "a\n".into(),
        "a\\b".into(),
        "a:b".into(),
        "é".into(),
        "a\0".into(),
        format!("x{}", "y".repeat(128)),
    ];
    for v in valid {
        assert!(SecretKey::new(v.clone()).is_ok(), "{v}");
    }
    for v in invalid {
        assert!(SecretKey::new(v.clone()).is_err(), "{v:?}");
    }
}

#[test]
fn secrets_never_print() {
    let payload = init();
    let text = format!("{payload:?}");
    assert!(!text.contains(KEY_A) && !text.contains(KEY_B) && !text.contains(SECRET));
    assert!(text.contains("<redacted>"));
    let v = SecretValue::new("hunter2").unwrap();
    assert_eq!(format!("{v:?}"), "<redacted>");
    assert_eq!(
        format!("{:?}", RedactedString::new("hunter2")),
        "<redacted>"
    );
    // Decode errors carry no content.
    let err = server(r#"{"type":"secret.set","id":"x","key":"k","value":"hunter2"}"#).unwrap_err();
    assert!(!format!("{err:?} {err}").contains("hunter2"));
}

#[test]
fn web_to_shell_and_commands() {
    assert_eq!(
        web(r#"{"type":"ui_ready"}"#),
        Ok(Decoded::Message(WebToShell::UiReady))
    );
    assert_eq!(
        web(r#"{"type":"remote_images","enabled":true}"#),
        Ok(Decoded::Message(WebToShell::RemoteImages(RemoteImages {
            enabled: true
        })))
    );
    assert!(matches!(
        web(r#"{"type":"open_external","url":"https://example.com/"}"#),
        Ok(Decoded::Message(WebToShell::OpenExternal(_)))
    ));
    let long = format!(
        r#"{{"type":"open_external","url":"https://example.com/{}"}}"#,
        "a".repeat(9000)
    );
    assert!(web(&long).is_err());
    assert!(web(r#"{"type":"remote_images","enabled":"yes"}"#).is_err());
    assert_eq!(
        encoded(&WebToShell::ShowHostSettings),
        "{\"type\":\"show_host_settings\"}\n"
    );

    let wire: Vec<&str> = ShellCommand::ALL.iter().map(|c| c.as_str()).collect();
    assert_eq!(
        wire,
        [
            "compose",
            "search",
            "command_palette",
            "reply",
            "reply_all",
            "forward",
            "done",
            "toggle_read",
            "undo",
            "next",
            "previous",
            "settings",
            "shortcuts",
            "toggle_sidebar",
            "refresh"
        ]
    );
    for c in ShellCommand::ALL {
        assert_eq!(
            serde_json::to_string(&c).unwrap(),
            format!("\"{}\"", c.as_str())
        );
        assert_eq!(ShellCommand::parse(c.as_str()), Some(c));
    }
}

/// The contract file is the source of truth: check our constants against it
/// so drift fails the build. Skipped (with a note) if the file is absent.
#[test]
fn matches_typescript_contract_source() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../packages/contracts/src/desktop-ipc.ts"
    );
    let Ok(ts) = std::fs::read_to_string(path) else {
        return;
    };
    assert!(ts.contains(&format!("DESKTOP_IPC_PROTOCOL = {PROTOCOL_VERSION};")));
    for t in ["init", "secret.result", "shutdown"]
        .iter()
        .chain(<ServerToShell as ProtocolMessage>::KNOWN_TYPES)
        .chain(<WebToShell as ProtocolMessage>::KNOWN_TYPES)
    {
        assert!(ts.contains(&format!("z.literal('{t}')")), "{t}");
    }
    for c in ShellCommand::ALL {
        assert!(ts.contains(&format!("'{}'", c.as_str())), "{}", c.as_str());
    }
    for code in FatalCode::ALL {
        assert!(ts.contains(&format!("'{}'", code.as_str())));
    }
    assert!(ts.contains(r"SecretKey = z.string().regex(/^[a-z0-9][a-z0-9._/-]{0,127}$/)"));
    assert!(ts.contains(r"z.string().regex(/^[A-Za-z0-9+/_-]{43,88}={0,2}$/)"));
    assert!(ts.contains("bootstrapSecret: z.string().min(43).max(256)"));
    assert!(ts.contains("blobKey: base64Key"));
    let activity = format!(
        "state: z.enum([{}])",
        ActivityState::ALL
            .iter()
            .map(|s| format!("'{}'", s.as_str()))
            .collect::<Vec<_>>()
            .join(", ")
    );
    assert!(ts.contains(&activity), "{activity}");
    assert!(ts.contains("value: z.string().max(65536)"));
    assert!(ts.contains("title: z.string().max(120), body: z.string().max(240)"));
    assert!(ts.contains("url: z.string().url().max(8192)"));
}
