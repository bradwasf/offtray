import Foundation
import XCTest

@testable import ShellKit

final class LineFramerTests: XCTestCase {
    private func lines(_ frames: [LineFramer.Frame]) -> [String] {
        frames.compactMap { if case .line(let d) = $0 { return String(decoding: d, as: UTF8.self) } else { return nil } }
    }

    func testSplitsAndBuffersPartialLines() {
        var f = LineFramer(maxLineBytes: 100)
        XCTAssertEqual(lines(f.append(Data("a\nb".utf8))), ["a"])
        XCTAssertEqual(lines(f.append(Data("c\r\n\n\nd\n".utf8))), ["bc", "d"])
        XCTAssertEqual(f.finish(), [])
    }

    func testByteByByteFeeding() {
        var f = LineFramer(maxLineBytes: 100)
        var out: [String] = []
        for b in Data("{\"type\":\"x\"}\n{}\n".utf8) { out += lines(f.append(Data([b]))) }
        XCTAssertEqual(out, ["{\"type\":\"x\"}", "{}"])
    }

    func testOversizedLineIsDroppedOnceAndFramingRecovers() {
        var f = LineFramer(maxLineBytes: 8)
        var frames = f.append(Data("0123456789".utf8))  // no newline yet, already too long
        XCTAssertEqual(frames, [.oversized])
        frames = f.append(Data("more-of-the-same-line".utf8))
        XCTAssertEqual(frames, [])
        frames = f.append(Data("end\nok\n".utf8))
        XCTAssertEqual(frames, [.line(Data("ok".utf8))])

        // Oversized with the newline in the same chunk.
        var g = LineFramer(maxLineBytes: 4)
        XCTAssertEqual(g.append(Data("toolong\nfine\n".utf8)), [.oversized, .line(Data("fine".utf8))])
        // Exactly at the limit is accepted.
        XCTAssertEqual(g.append(Data("1234\n".utf8)), [.line(Data("1234".utf8))])
    }

    func testTruncatedAtEOF() {
        var f = LineFramer(maxLineBytes: 100)
        _ = f.append(Data("{\"type\":".utf8))
        XCTAssertEqual(f.finish(), [.truncatedAtEOF])
    }
}

final class ServerMessageDecodingTests: XCTestCase {
    private func decode(_ s: String) -> Result<ServerMessage, ProtocolDecodeError> {
        ServerMessageDecoder.decode(Data(s.utf8))
    }

    func testValidMessages() throws {
        XCTAssertEqual(
            try decode(#"{"type":"ready","protocol":1,"port":4100,"origin":"http://127.0.0.1:4100","serverVersion":"1.2.3"}"#).get(),
            .ready(protocolVersion: 1, port: 4100, origin: "http://127.0.0.1:4100", serverVersion: "1.2.3"))
        XCTAssertEqual(
            try decode(#"{"type":"fatal","code":"migration_failed","message":"m"}"#).get(), .fatal(code: .migrationFailed, message: "m"))
        XCTAssertEqual(try decode(#"{"type":"secret.get","id":7,"key":"gmail/a1"}"#).get(), .secretGet(id: 7, key: SecretKey("gmail/a1")!))
        XCTAssertEqual(
            try decode(#"{"type":"secret.set","id":8,"key":"k","value":"v"}"#).get(),
            .secretSet(id: 8, key: SecretKey("k")!, value: Redacted("v")))
        XCTAssertEqual(try decode(#"{"type":"secret.delete","id":9,"key":"k"}"#).get(), .secretDelete(id: 9, key: SecretKey("k")!))
        XCTAssertEqual(try decode(#"{"type":"badge","count":0}"#).get(), .badge(count: 0))
        XCTAssertEqual(try decode(#"{"type":"notify","title":"t","body":""}"#).get(), .notify(title: "t", body: ""))
        // Extra fields are ignored, as zod does by default.
        XCTAssertEqual(try decode(#"{"type":"badge","count":2,"extra":true}"#).get(), .badge(count: 2))
    }

    func testUnknownTypesAreReportedNotRejected() throws {
        XCTAssertEqual(try decode(#"{"type":"future.thing","x":1}"#).get(), .unknown(type: "future.thing"))
        let long = String(repeating: "z", count: 500)
        XCTAssertEqual(try decode(#"{"type":"\#(long)"}"#).get(), .unknown(type: String(long.prefix(64))))
    }

    func testMalformed() {
        for s in ["", "not json", "[]", "42", "null", #"{"no":"type"}"#, #"{"type":5}"#, #"{"type":null}"#, "{\"type\":\"badge\"", "\u{FF}\u{FE}"] {
            XCTAssertEqual(decode(s), .failure(.malformed), s)
        }
        XCTAssertEqual(ServerMessageDecoder.decode(Data([0x7B, 0xFF, 0x7D])), .failure(.malformed))
    }

    func testInvalidFields() {
        let cases: [(String, String)] = [
            (#"{"type":"ready","protocol":2,"port":1,"origin":"http://127.0.0.1:1","serverVersion":"x"}"#, "protocol"),
            (#"{"type":"ready","protocol":1,"port":0,"origin":"http://127.0.0.1:1","serverVersion":"x"}"#, "port"),
            (#"{"type":"ready","protocol":1,"port":70000,"origin":"http://127.0.0.1:1","serverVersion":"x"}"#, "port"),
            (#"{"type":"ready","protocol":1,"port":"80","origin":"http://127.0.0.1:1","serverVersion":"x"}"#, "shape"),
            (#"{"type":"ready","protocol":1,"port":80,"serverVersion":"x"}"#, "shape"),
            (#"{"type":"fatal","code":"oops","message":"m"}"#, "code"),
            (#"{"type":"secret.get","id":1.5,"key":"k"}"#, "shape"),
            (#"{"type":"secret.get","id":true,"key":"k"}"#, "shape"),
            (#"{"type":"secret.get","id":"1","key":"k"}"#, "shape"),
            (#"{"type":"secret.get","id":1,"key":"../etc"}"#, "key"),
            (#"{"type":"secret.get","id":1,"key":"UPPER"}"#, "key"),
            (#"{"type":"secret.delete","id":1,"key":""}"#, "key"),
            (#"{"type":"secret.set","id":1,"key":"k","value":null}"#, "shape"),
            (#"{"type":"badge","count":-1}"#, "count"),
            (#"{"type":"badge","count":true}"#, "shape"),
            (#"{"type":"notify","title":"t"}"#, "shape"),
        ]
        for (json, field) in cases {
            guard case .failure(.invalid(_, let got)) = decode(json) else {
                XCTFail("expected invalid(\(field)) for \(json), got \(decode(json))")
                continue
            }
            XCTAssertEqual(got, field, json)
        }
    }

    func testLengthLimitsCountUTF16LikeZod() {
        let okValue = String(repeating: "a", count: 65_536)
        XCTAssertNoThrow(try decode(#"{"type":"secret.set","id":1,"key":"k","value":"\#(okValue)"}"#).get())
        XCTAssertEqual(
            decode(#"{"type":"secret.set","id":1,"key":"k","value":"\#(okValue)a"}"#), .failure(.invalid(type: "secret.set", field: "value")))
        // 60 emoji = 120 UTF-16 units: allowed; 61 is not.
        let emoji60 = String(repeating: "\u{1F600}", count: 60)
        XCTAssertNoThrow(try decode(#"{"type":"notify","title":"\#(emoji60)","body":""}"#).get())
        XCTAssertEqual(
            decode(#"{"type":"notify","title":"\#(emoji60 + "\u{1F600}")","body":""}"#), .failure(.invalid(type: "notify", field: "title")))
        XCTAssertEqual(
            decode(#"{"type":"notify","title":"","body":"\#(String(repeating: "b", count: 241))"}"#),
            .failure(.invalid(type: "notify", field: "body")))
    }
}

final class ShellMessageEncodingTests: XCTestCase {
    private func object(_ m: ShellMessage) throws -> [String: Any] {
        let line = try m.encodedLine()
        XCTAssertEqual(line.last, 0x0A)
        XCTAssertEqual(line.filter { $0 == 0x0A }.count, 1, "exactly one newline per message")
        return try XCTUnwrap(JSONSerialization.jsonObject(with: line.dropLast()) as? [String: Any])
    }

    func testInit() throws {
        let payload = InitPayload(
            dataDir: "/tmp/data\nx", webRoot: "/w", databaseKey: Redacted(String(repeating: "A", count: 43) + "="),
            bootstrapSecret: Redacted(String(repeating: "b", count: 43)), preferredPort: 0, demo: true)
        let o = try object(.`init`(payload))
        XCTAssertEqual(o["type"] as? String, "init")
        XCTAssertEqual(o["protocol"] as? Int, 1)
        XCTAssertEqual(o["dataDir"] as? String, "/tmp/data\nx")
        XCTAssertEqual(o["preferredPort"] as? Int, 0)
        XCTAssertEqual((o["demo"] as? NSNumber).map { CFGetTypeID($0) == CFBooleanGetTypeID() }, true)
        XCTAssertEqual(o["bootstrapSecret"] as? String, String(repeating: "b", count: 43))
        XCTAssertEqual(o.count, 8)
    }

    func testSecretResultAlwaysCarriesValueKey() throws {
        let none = try object(.secretResult(id: 3, ok: true, value: nil))
        XCTAssertTrue(none["value"] is NSNull, "value must be explicit null, not omitted")
        XCTAssertEqual(none["id"] as? Int, 3)
        let some = try object(.secretResult(id: 4, ok: true, value: Redacted("s\"\n")))
        XCTAssertEqual(some["value"] as? String, "s\"\n")
        XCTAssertEqual(try object(.shutdown) as NSDictionary, ["type": "shutdown"] as NSDictionary)
    }

    func testRedactedNeverPrints() {
        let secret = Redacted("hunter2")
        XCTAssertEqual("\(secret)", "<redacted>")
        XCTAssertEqual(String(reflecting: secret), "<redacted>")
        var dumped = ""
        dump(secret, to: &dumped)
        XCTAssertFalse(dumped.contains("hunter2"))
        let payload = InitPayload(dataDir: "/d", webRoot: "/w", databaseKey: Redacted("KEY-MATERIAL"), bootstrapSecret: secret, preferredPort: 1, demo: false)
        XCTAssertFalse("\(payload)".contains("hunter2"))
        XCTAssertFalse("\(payload)".contains("KEY-MATERIAL"))
    }
}

final class SecretKeyTests: XCTestCase {
    func testMatrix() {
        let valid = ["a", "0", "gmail/account-1", "imap.example.com/user_1", "a/b/c", "x" + String(repeating: "y", count: 127)]
        let invalid = [
            "", "-a", ".a", "_a", "/a", "A", "aB", "a b", "a\n", "a\\b", "a:b", "é", "a\u{0}",
            "x" + String(repeating: "y", count: 128),
        ]
        for v in valid { XCTAssertNotNil(SecretKey(v), v) }
        for v in invalid { XCTAssertNil(SecretKey(v), v.debugDescription) }
        XCTAssertFalse("\(SecretKey("gmail/a")!)".contains("gmail"))
    }
}
