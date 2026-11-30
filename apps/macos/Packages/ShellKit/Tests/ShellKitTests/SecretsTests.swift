import Foundation
import Security
import XCTest

@testable import ShellKit

final class SecretBrokerTests: XCTestCase {
    private let key = SecretKey("gmail/account-1")!

    func testRoundTrip() {
        let broker = SecretBroker(store: InMemorySecretStore())
        XCTAssertEqual(broker.handle(.get(id: 1, key: key)), .secretResult(id: 1, ok: true, value: nil))
        XCTAssertEqual(broker.handle(.set(id: 2, key: key, value: Redacted("pw"))), .secretResult(id: 2, ok: true, value: nil))
        XCTAssertEqual(broker.handle(.get(id: 3, key: key)), .secretResult(id: 3, ok: true, value: Redacted("pw")))
        XCTAssertEqual(broker.handle(.delete(id: 4, key: key)), .secretResult(id: 4, ok: true, value: nil))
        XCTAssertEqual(broker.handle(.delete(id: 5, key: key)), .secretResult(id: 5, ok: true, value: nil), "idempotent")
        XCTAssertEqual(broker.handle(.get(id: 6, key: key)), .secretResult(id: 6, ok: true, value: nil))
    }

    func testValueCaps() {
        let store = InMemorySecretStore()
        let broker = SecretBroker(store: store)
        let max = String(repeating: "a", count: SecretBroker.maxValueUTF16)
        XCTAssertEqual(broker.handle(.set(id: 1, key: key, value: Redacted(max))), .secretResult(id: 1, ok: true, value: nil))
        XCTAssertEqual(broker.handle(.set(id: 2, key: key, value: Redacted(max + "a"))), .secretResult(id: 2, ok: false, value: nil))
        // 65 536 UTF-16 units of 4-byte scalars = 131 072 bytes: allowed. The
        // byte cap still bounds anything that slips past the unit count.
        XCTAssertLessThanOrEqual(String(repeating: "\u{1F600}", count: 32_768).utf8.count, SecretBroker.maxValueBytes)
    }

    func testStoreFailureAndBadDataAreReportedNotThrown() throws {
        let store = InMemorySecretStore()
        let broker = SecretBroker(store: store)
        store.setFailNextOperation()
        XCTAssertEqual(broker.handle(.get(id: 1, key: key)), .secretResult(id: 1, ok: false, value: nil))
        try store.write(account: key.rawValue, data: Data([0xFF, 0xFE]))
        XCTAssertEqual(broker.handle(.get(id: 2, key: key)), .secretResult(id: 2, ok: false, value: nil))
    }

    func testAsyncPreservesOrder() {
        let broker = SecretBroker(store: InMemorySecretStore())
        let done = expectation(description: "replies")
        done.expectedFulfillmentCount = 50
        let lock = NSLock()
        nonisolated(unsafe) var ids: [Int] = []
        for i in 0..<50 {
            broker.handleAsync(.get(id: i, key: key)) { reply in
                if case .secretResult(let id, _, _) = reply { lock.withLock { ids.append(id) } }
                done.fulfill()
            }
        }
        wait(for: [done], timeout: 5)
        XCTAssertEqual(lock.withLock { ids }, Array(0..<50))
    }
}

final class DatabaseKeyProviderTests: XCTestCase {
    func testCreatesOnceThenReuses() throws {
        let store = InMemorySecretStore()
        let provider = DatabaseKeyProvider(store: store)
        let first = try provider.loadOrCreate()
        XCTAssertTrue(first.created)
        XCTAssertEqual(Data(base64Encoded: first.key.reveal)?.count, 32)
        XCTAssertEqual(first.key.reveal.count, 44)
        XCTAssertNotNil(first.key.reveal.range(of: #"^[A-Za-z0-9+/_-]{43,88}={0,2}$"#, options: .regularExpression), "contract base64Key")
        let second = try provider.loadOrCreate()
        XCTAssertFalse(second.created)
        XCTAssertEqual(first.key, second.key)
    }

    func testCorruptKeyIsNeverOverwritten() throws {
        let store = InMemorySecretStore()
        try store.write(account: DatabaseKeyProvider.account, data: Data(repeating: 1, count: 16))
        XCTAssertThrowsError(try DatabaseKeyProvider(store: store).loadOrCreate()) {
            XCTAssertEqual($0 as? DatabaseKeyProvider.Failure, .corruptKey)
        }
        XCTAssertEqual(try store.read(account: DatabaseKeyProvider.account)?.count, 16)
    }

    func testBootstrapSecretsAreFreshAnd256Bit() throws {
        let a = try SecureRandom.bootstrapSecret().reveal
        let b = try SecureRandom.bootstrapSecret().reveal
        XCTAssertNotEqual(a, b)
        XCTAssertEqual(a.count, 43)
        XCTAssertNil(a.rangeOfCharacter(from: CharacterSet(charactersIn: "+/=")))
    }
}

/// Real Keychain round trip in the user's login keychain, under a unique
/// test-only service (`<bundleId>.tests.<uuid>…`). Every item is deleted in
/// tearDown. If the system would show an access prompt, the test is skipped.
final class KeychainStoreTests: XCTestCase {
    private var namespace: KeychainNamespace!

    override func setUpWithError() throws {
        KeychainInteraction.disableForProcess()
        let bundleId = try Repo.config().bundleId
        namespace = .tests(bundleId: bundleId, run: "unit-" + UUID().uuidString.prefix(8).lowercased())
    }

    override func tearDownWithError() throws {
        for service in [namespace.databaseService, namespace.secretsService] {
            _ = try? KeychainStore(service: service, allowUserInteraction: false).deleteAll()
        }
    }

    private func skipIfPrompting(_ body: () throws -> Void) throws {
        do { try body() } catch let error as KeychainError where error.wouldPrompt {
            throw XCTSkip("Keychain would prompt for access (\(error.status)); skipped rather than weakening access control")
        } catch let error as KeychainError where error.status == errSecNotAvailable || error.status == errSecNoSuchKeychain {
            throw XCTSkip("No usable default keychain in this session (\(error.status))")
        }
    }

    func testRoundTripUnderTestService() throws {
        XCTAssertTrue(namespace.base.contains(".tests."))
        let store = KeychainStore(service: namespace.secretsService, allowUserInteraction: false)
        try skipIfPrompting {
            XCTAssertNil(try store.read(account: "probe"))
            try store.write(account: "probe", data: Data("one".utf8))
            XCTAssertEqual(try store.read(account: "probe"), Data("one".utf8))
            try store.write(account: "probe", data: Data("two".utf8))  // update path
            XCTAssertEqual(try store.read(account: "probe"), Data("two".utf8))
            try store.write(account: "other", data: Data("x".utf8))
            // Another service cannot see these items.
            let foreign = KeychainStore(service: namespace.databaseService, allowUserInteraction: false)
            XCTAssertNil(try foreign.read(account: "probe"))
            try store.delete(account: "probe")
            try store.delete(account: "probe")
            XCTAssertNil(try store.read(account: "probe"))
            XCTAssertEqual(try store.deleteAll(), 1)
            XCTAssertNil(try store.read(account: "other"))
        }
    }

    func testDatabaseKeyThroughRealKeychain() throws {
        let store = KeychainStore(service: namespace.databaseService, allowUserInteraction: false)
        try skipIfPrompting {
            let provider = DatabaseKeyProvider(store: store)
            let created = try provider.loadOrCreate()
            XCTAssertTrue(created.created)
            XCTAssertEqual(try provider.loadOrCreate().key, created.key)
            XCTAssertEqual(try store.deleteAll(), 1)
        }
    }

    func testItemAttributes() throws {
        let store = KeychainStore(service: namespace.secretsService, allowUserInteraction: false)
        try skipIfPrompting {
            try store.write(account: "attr", data: Data("v".utf8))
            let query: [String: Any] = [
                kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: namespace.secretsService,
                kSecAttrAccount as String: "attr", kSecReturnAttributes as String: true,
                kSecMatchLimit as String: kSecMatchLimitOne,
            ]
            var result: CFTypeRef?
            XCTAssertEqual(SecItemCopyMatching(query as CFDictionary, &result), errSecSuccess)
            let attrs = try XCTUnwrap(result as? [String: Any])
            XCTAssertEqual(attrs[kSecAttrSynchronizable as String] as? Bool ?? false, false)
            try store.delete(account: "attr")
        }
    }
}
