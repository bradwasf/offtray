//! Line framing (sync) and the async reader/writer.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use offtray_ipc::{Frame, LineFramer};

fn push(f: &mut LineFramer, data: &[u8]) -> Vec<Frame> {
    let mut out = Vec::new();
    f.push(data, &mut out);
    out
}

fn line(s: &str) -> Frame {
    Frame::Line(s.as_bytes().to_vec())
}

#[test]
fn splits_and_buffers_partial_lines() {
    let mut f = LineFramer::new(100);
    assert_eq!(push(&mut f, b"a\nb"), [line("a")]);
    assert_eq!(push(&mut f, b"c\r\n\n\nd\n"), [line("bc"), line("d")]);
    let mut out = Vec::new();
    f.finish(&mut out);
    assert_eq!(out, []);
}

#[test]
fn byte_by_byte() {
    let mut f = LineFramer::new(100);
    let mut out = Vec::new();
    for b in b"{\"type\":\"x\"}\n{}\n" {
        f.push(&[*b], &mut out);
    }
    assert_eq!(out, [line("{\"type\":\"x\"}"), line("{}")]);
}

#[test]
fn oversized_line_dropped_once_and_framing_recovers() {
    let mut f = LineFramer::new(8);
    assert_eq!(push(&mut f, b"0123456789"), [Frame::Oversized]);
    assert_eq!(push(&mut f, b"more-of-the-same-line"), []);
    assert_eq!(push(&mut f, b"end\nok\n"), [line("ok")]);

    let mut g = LineFramer::new(4);
    assert_eq!(
        push(&mut g, b"toolong\nfine\n"),
        [Frame::Oversized, line("fine")]
    );
    // Exactly at the limit is accepted, with or without CR.
    assert_eq!(push(&mut g, b"1234\n"), [line("1234")]);
    assert_eq!(push(&mut g, b"1234\r\n"), [line("1234")]);
    assert_eq!(push(&mut g, b"1234"), []);
    assert_eq!(push(&mut g, b"\r"), []);
    assert_eq!(push(&mut g, b"\n"), [line("1234")]);
    assert_eq!(push(&mut g, b"12345\n"), [Frame::Oversized]);
}

#[test]
fn truncated_at_eof() {
    let mut f = LineFramer::new(100);
    assert_eq!(push(&mut f, b"{\"type\":"), []);
    let mut out = Vec::new();
    f.finish(&mut out);
    assert_eq!(out, [Frame::TruncatedAtEof]);
}

#[cfg(feature = "tokio")]
mod async_io {
    use offtray_ipc::*;

    #[tokio::test]
    async fn reader_and_writer_round_trip_over_a_pipe() {
        let (a, b) = tokio::io::duplex(64);
        let writer = tokio::spawn(async move {
            let mut w = NdjsonWriter::new(a);
            w.send(&ServerToShell::Badge(Badge { count: 5 }))
                .await
                .unwrap();
            w.close().await.unwrap();
        });
        let mut r = NdjsonReader::new(b);
        let first = r.next_message::<ServerToShell>().await.unwrap().unwrap();
        assert_eq!(
            first,
            Ok(Decoded::Message(ServerToShell::Badge(Badge { count: 5 })))
        );
        assert_eq!(r.next_message::<ServerToShell>().await.unwrap(), None);
        writer.await.unwrap();
    }

    #[tokio::test]
    async fn reader_reports_noise_and_keeps_going() {
        let mut input = Vec::new();
        input.extend_from_slice(b"this is not json\n");
        input.extend_from_slice(b"{\"type\":\"badge\",\"count\":-1}\n");
        input.extend_from_slice(b"{\"type\":\"stub.unknown\",\"payload\":1}\n");
        input.extend_from_slice(b"{\"type\":\"notify\",\"title\":\"");
        input.extend(std::iter::repeat_n(b'x', 600 * 1024));
        input.extend_from_slice(b"\"}\n");
        input.extend_from_slice(b"{\"type\":\"badge\",\"count\":3}\n");
        input.extend_from_slice(b"{\"type\":\"bad");
        let mut r = NdjsonReader::new(&input[..]);
        let mut got = Vec::new();
        while let Some(m) = r.next_message::<ServerToShell>().await.unwrap() {
            got.push(match m {
                Ok(Decoded::Message(ServerToShell::Badge(b))) => format!("badge {}", b.count),
                Ok(Decoded::Message(_)) => "other".into(),
                Ok(Decoded::Unknown(u)) => format!("unknown {}", u.as_str()),
                Err(e) => e.kind().to_owned(),
            });
        }
        assert_eq!(
            got,
            [
                "not_json",
                "invalid",
                "unknown stub.unknown",
                "oversized",
                "badge 3",
                "truncated"
            ]
        );
    }
}
