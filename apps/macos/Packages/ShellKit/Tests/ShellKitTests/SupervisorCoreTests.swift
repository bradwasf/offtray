import Foundation
import XCTest

@testable import ShellKit

final class RestartPolicyTests: XCTestCase {
    func testExponentialBackoffAndCap() {
        let p = RestartPolicy(baseDelay: .milliseconds(500), multiplier: 2, maxDelay: .seconds(4), maxRestarts: 5, window: .seconds(60))
        XCTAssertEqual(p.delay(forAttempt: 1), .milliseconds(500))
        XCTAssertEqual(p.delay(forAttempt: 2), .seconds(1))
        XCTAssertEqual(p.delay(forAttempt: 3), .seconds(2))
        XCTAssertEqual(p.delay(forAttempt: 4), .seconds(4))
        XCTAssertEqual(p.delay(forAttempt: 10), .seconds(4))

        XCTAssertEqual(p.decide(crashTimes: [10], now: 10), .restart(attempt: 1, after: .milliseconds(500)))
        XCTAssertEqual(p.decide(crashTimes: [1, 2, 3, 4, 5], now: 5), .restart(attempt: 5, after: .seconds(4)))
        XCTAssertEqual(p.decide(crashTimes: [1, 2, 3, 4, 5, 6], now: 6), .giveUp(crashes: 6))
        // Old crashes age out of the window.
        XCTAssertEqual(p.decide(crashTimes: [1, 2, 3, 4, 5, 100], now: 100), .restart(attempt: 1, after: .milliseconds(500)))
    }
}

final class SupervisorCoreTests: XCTestCase {
    let ready = ServerReady(port: 4100, origin: Origin(scheme: "http", host: "127.0.0.1", port: 4100)!, serverVersion: "1")
    let timings = SupervisorTimings(readyTimeout: .seconds(10), shutdownGrace: .seconds(5), termGrace: .seconds(3), killGrace: .seconds(2))

    func makeCore(maxRestarts: Int = 2) -> SupervisorCore {
        SupervisorCore(policy: RestartPolicy(baseDelay: .seconds(1), maxDelay: .seconds(8), maxRestarts: maxRestarts, window: .seconds(60)), timings: timings)
    }

    func testHappyPathAndGracefulStop() {
        var c = makeCore()
        XCTAssertEqual(c.handle(.start, now: 0), [.launch(generation: 1), .scheduleReadyTimeout(generation: 1, after: .seconds(10))])
        XCTAssertEqual(c.state, .starting(attempt: 0))
        XCTAssertEqual(c.handle(.launched(generation: 1), now: 0), [])
        XCTAssertEqual(c.handle(.ready(generation: 1, ready), now: 1), [])
        XCTAssertEqual(c.state, .running(ready))
        XCTAssertEqual(c.handle(.start, now: 1), [], "start while running is a no-op")
        XCTAssertEqual(c.handle(.readyTimeout(generation: 1), now: 10), [], "stale ready timeout ignored")
        XCTAssertEqual(
            c.handle(.stop, now: 2),
            [.sendShutdown(generation: 1), .scheduleStopTimer(generation: 1, stage: .awaitingGracefulExit, after: .seconds(5))])
        XCTAssertEqual(c.state, .stopping)
        XCTAssertEqual(c.handle(.exited(generation: 1, .exited(0)), now: 3), [])
        XCTAssertEqual(c.state, .stopped)
        XCTAssertEqual(c.handle(.stopTimerFired(generation: 1, stage: .awaitingGracefulExit), now: 7), [], "timer after exit ignored")
    }

    func testStopEscalatesToTermThenKill() {
        var c = makeCore()
        _ = c.handle(.start, now: 0)
        _ = c.handle(.launched(generation: 1), now: 0)
        _ = c.handle(.ready(generation: 1, ready), now: 0)
        _ = c.handle(.stop, now: 1)
        XCTAssertEqual(
            c.handle(.stopTimerFired(generation: 1, stage: .awaitingGracefulExit), now: 6),
            [.closeStdin(generation: 1), .signal(generation: 1, SIGTERM), .scheduleStopTimer(generation: 1, stage: .awaitingTerm, after: .seconds(3))])
        XCTAssertEqual(
            c.handle(.stopTimerFired(generation: 1, stage: .awaitingTerm), now: 9),
            [.signal(generation: 1, SIGKILL), .scheduleStopTimer(generation: 1, stage: .awaitingKill, after: .seconds(2))])
        XCTAssertEqual(c.handle(.exited(generation: 1, .signaled(SIGKILL)), now: 9.1), [])
        XCTAssertEqual(c.state, .stopped)
    }

    func testCrashRestartsWithBackoffThenGivesUp() {
        var c = makeCore(maxRestarts: 2)
        _ = c.handle(.start, now: 0)
        _ = c.handle(.launched(generation: 1), now: 0)
        _ = c.handle(.ready(generation: 1, ready), now: 0)

        XCTAssertEqual(c.handle(.exited(generation: 1, .exited(1)), now: 10), [.scheduleRestart(token: 1, after: .seconds(1))])
        XCTAssertEqual(c.state, .restarting(attempt: 1, delay: .seconds(1)))
        XCTAssertEqual(c.handle(.restartTimerFired(token: 99), now: 11), [], "wrong token ignored")
        XCTAssertEqual(c.handle(.restartTimerFired(token: 1), now: 11), [.launch(generation: 2), .scheduleReadyTimeout(generation: 2, after: .seconds(10))])
        XCTAssertEqual(c.state, .starting(attempt: 1))
        _ = c.handle(.launched(generation: 2), now: 11)
        XCTAssertEqual(c.handle(.exited(generation: 1, .exited(1)), now: 11), [], "exit of an old generation ignored")

        // Crash before ready also counts.
        XCTAssertEqual(c.handle(.exited(generation: 2, .signaled(SIGSEGV)), now: 12), [.scheduleRestart(token: 2, after: .seconds(2))])
        _ = c.handle(.restartTimerFired(token: 2), now: 14)
        _ = c.handle(.launched(generation: 3), now: 14)
        XCTAssertEqual(c.handle(.exited(generation: 3, .exited(1)), now: 15), [])
        XCTAssertEqual(c.state, .crashed(.crashLoop(crashes: 3, lastExit: .exited(1), lastReason: nil)))

        // User retry gets a fresh budget.
        XCTAssertEqual(c.handle(.start, now: 16), [.launch(generation: 4), .scheduleReadyTimeout(generation: 4, after: .seconds(10))])
        XCTAssertTrue(c.crashTimes.isEmpty)
    }

    func testStopDuringBackoffCancelsRestart() {
        var c = makeCore()
        _ = c.handle(.start, now: 0)
        _ = c.handle(.launched(generation: 1), now: 0)
        _ = c.handle(.exited(generation: 1, .exited(1)), now: 1)
        XCTAssertEqual(c.handle(.stop, now: 1.5), [])
        XCTAssertEqual(c.state, .stopped)
        XCTAssertEqual(c.handle(.restartTimerFired(token: 1), now: 2), [])
        XCTAssertEqual(c.state, .stopped)
    }

    func testReadyTimeoutTerminatesAndCountsAsCrash() {
        var c = makeCore()
        _ = c.handle(.start, now: 0)
        _ = c.handle(.launched(generation: 1), now: 0)
        XCTAssertEqual(
            c.handle(.readyTimeout(generation: 1), now: 10),
            [.closeStdin(generation: 1), .signal(generation: 1, SIGTERM), .scheduleStopTimer(generation: 1, stage: .awaitingTerm, after: .seconds(3))])
        XCTAssertEqual(c.handle(.exited(generation: 1, .signaled(SIGTERM)), now: 10.2), [.scheduleRestart(token: 1, after: .seconds(1))])
    }

    func testInvalidReadyAndPostReadyFailure() {
        var c = makeCore()
        _ = c.handle(.start, now: 0)
        _ = c.handle(.launched(generation: 1), now: 0)
        XCTAssertEqual(c.handle(.readyInvalid(generation: 1, reason: "bad origin"), now: 1).first, .closeStdin(generation: 1))
        XCTAssertEqual(c.state, .starting(attempt: 0))
        _ = c.handle(.exited(generation: 1, .exited(0)), now: 1)
        _ = c.handle(.restartTimerFired(token: 1), now: 2)
        _ = c.handle(.launched(generation: 2), now: 2)
        _ = c.handle(.ready(generation: 2, ready), now: 2)
        XCTAssertEqual(c.handle(.postReadyFailed(generation: 1, reason: "x"), now: 3), [], "stale generation")
        XCTAssertEqual(c.handle(.postReadyFailed(generation: 2, reason: "exchange failed"), now: 3).first, .closeStdin(generation: 2))
        _ = c.handle(.exited(generation: 2, .exited(1)), now: 3)
        XCTAssertEqual(c.handle(.stop, now: 3), [])
        XCTAssertEqual(c.state, .stopped)
    }

    func testFatalIsNotRetried() {
        var c = makeCore()
        _ = c.handle(.start, now: 0)
        _ = c.handle(.launched(generation: 1), now: 0)
        XCTAssertEqual(
            c.handle(.fatal(generation: 1, code: .databaseKeyRejected, message: "key"), now: 1),
            [.scheduleStopTimer(generation: 1, stage: .awaitingGracefulExit, after: .seconds(3))])
        XCTAssertEqual(c.handle(.exited(generation: 1, .exited(1)), now: 1.1), [])
        XCTAssertEqual(c.state, .crashed(.fatal(.databaseKeyRejected, "key")))
    }

    func testPortUnavailableRetriesOnceWithFreePort() {
        var c = makeCore()
        _ = c.handle(.start, now: 0)
        _ = c.handle(.launched(generation: 1), now: 0)
        _ = c.handle(.fatal(generation: 1, code: .portUnavailable, message: "busy"), now: 1)
        XCTAssertEqual(
            c.handle(.exited(generation: 1, .exited(1)), now: 1),
            [.clearPreferredPort, .launch(generation: 2), .scheduleReadyTimeout(generation: 2, after: .seconds(10))])
        _ = c.handle(.launched(generation: 2), now: 1)
        _ = c.handle(.fatal(generation: 2, code: .portUnavailable, message: "busy"), now: 2)
        XCTAssertEqual(c.handle(.exited(generation: 2, .exited(1)), now: 2), [])
        XCTAssertEqual(c.state, .crashed(.fatal(.portUnavailable, "busy")))
    }

    func testLaunchFailureIsTerminal() {
        var c = makeCore()
        _ = c.handle(.start, now: 0)
        XCTAssertEqual(c.handle(.launchFailed(generation: 1, reason: "missing runtime"), now: 0), [])
        XCTAssertEqual(c.state, .crashed(.launchFailed("missing runtime")))
        XCTAssertEqual(c.handle(.readyTimeout(generation: 1), now: 10), [], "no process, no timeout handling")
    }

    func testRestartWhileRunningRelaunchesAfterExit() {
        var c = makeCore()
        _ = c.handle(.start, now: 0)
        _ = c.handle(.launched(generation: 1), now: 0)
        _ = c.handle(.ready(generation: 1, ready), now: 0)
        XCTAssertEqual(c.handle(.restart, now: 1).first, .sendShutdown(generation: 1))
        XCTAssertEqual(c.state, .stopping)
        XCTAssertEqual(c.handle(.exited(generation: 1, .exited(0)), now: 2), [.launch(generation: 2), .scheduleReadyTimeout(generation: 2, after: .seconds(10))])
        // stop wins over a pending restart
        _ = c.handle(.launched(generation: 2), now: 2)
        _ = c.handle(.restart, now: 3)
        _ = c.handle(.stop, now: 3)
        _ = c.handle(.exited(generation: 2, .exited(0)), now: 4)
        XCTAssertEqual(c.state, .stopped)
    }
}
