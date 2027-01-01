import CoreVideo
import RcsFFI
import XCTest
@testable import RcsAppleCore

@MainActor
final class ReconnectTests: XCTestCase {
    func testOnlyPassingProblemsAreRetried() {
        let retried = ConnectionFailure.Kind.allCases.filter(\.canRetry)
        XCTAssertEqual(retried, [.offline, .hostClosed, .interrupted])
        for kind in ConnectionFailure.Kind.allCases where !kind.canRetry {
            XCTAssertNil(ReconnectPolicy().delay(after: kind, attempts: 0, elapsed: 0), kind.rawValue)
        }
    }

    func testFailuresAreReadFromTheCore() {
        for kind in ConnectionFailure.Kind.allCases {
            let failure = ConnectionFailure(RcsError.Network(msg: "[\(kind.rawValue)] why [really]"))
            XCTAssertEqual(failure, ConnectionFailure(kind: kind, message: "why [really]"))
        }
        // Without a kind that is known here, nothing is retried.
        for text in ["timed out", "[new] x", "[", "", "[::1]:5 refused"] {
            XCTAssertEqual(ConnectionFailure(coded: text), ConnectionFailure(kind: .unknown, message: text))
        }
        XCTAssertEqual(ConnectionFailure(RcsError.Closed).kind, .cancelled)
        XCTAssertEqual(ConnectionFailure(RcsError.InvalidArgument(msg: "x")).message, "x")
    }

    func testDelaysGrowUntilTheLimit() {
        let policy = ReconnectPolicy()
        var (elapsed, delays) = (0.0, [Double]())
        while let delay = policy.delay(after: .interrupted, attempts: delays.count, elapsed: elapsed) {
            delays.append(delay)
            elapsed += delay
        }
        XCTAssertEqual(delays, [1, 2, 4, 4, 4, 4, 4, 4])
        XCTAssertLessThan(elapsed, 30)

        let last = ConnectionFailure(kind: .interrupted, message: "x")
        XCTAssertEqual(ReconnectPolicy.final(last).kind, .gaveUp)
        XCTAssertEqual(ReconnectPolicy.final(ConnectionFailure(kind: .offline, message: "x")).kind, .offline)
        let refused = ConnectionFailure(kind: .wrongPassword, message: "x")
        XCTAssertEqual(ReconnectPolicy.final(refused), refused)
    }

    // MARK: - The controller, with a real host on 127.0.0.1

    private final class HostEvents: RcsHostCallback {
        func onPower(action: FfiPowerAction) {}
        func onClientConnected(peerAddr: String, clientName: String, profile: FfiStreamProfile) {}
        func onClientDisconnected(peerAddr: String) {}
        func onInput(event: FfiInputEvent) {}
        func onRequestKeyframe() {}
        func onClipboardText(text: String) {}
    }

    /// Lets a test end the session, and decide what the next attempts do.
    private final class Link: @unchecked Sendable {
        private let lock = NSLock()
        private var callback: RcsClientCallback?
        private var count = 0
        private var failure: RcsError?
        let address: String

        init(address: String) { self.address = address }

        var attempts: Int { lock.withLock { count } }
        func failNext(_ message: String?) {
            lock.withLock { failure = message.map { RcsError.Network(msg: $0) } }
        }
        func end(_ reason: String) { lock.withLock { callback }?.onDisconnected(reason: reason) }

        func connect(_ cancel: ConnectCancel, _ callback: RcsClientCallback) throws -> RcsClient {
            let failure = lock.withLock {
                count += 1
                self.callback = callback
                return self.failure
            }
            if let failure { throw failure }
            return try RcsClient.connect(serverAddr: address, token: "t", clientName: "c", profile: .office,
                                         cancel: cancel, callback: callback)
        }
    }

    private func session(limit: TimeInterval = 5) async throws -> (RcsHost, Link, RcsClientController) {
        let host = try RcsHost.start(bindAddr: "127.0.0.1:0", token: "t", hostName: "h", width: 64, height: 64,
                                     fps: 30, videoCodec: .h264AnnexB, callback: HostEvents())
        let link = Link(address: "127.0.0.1:\(host.localPort())")
        var policy = ReconnectPolicy()
        (policy.firstDelay, policy.maxDelay, policy.limit) = (0.05, 0.1, limit)
        let client = RcsClientController(reconnectPolicy: policy)
        client.start(ConnectionRequest(profile: .gaming, key: "", connector: link.connect))
        try await wait { if case .connected = client.state { return true } else { return false } }
        var frame: CVPixelBuffer?
        CVPixelBufferCreate(nil, 64, 64, kCVPixelFormatType_32BGRA, nil, &frame)
        client.frameStore.update(pixelBuffer: try XCTUnwrap(frame))
        return (host, link, client)
    }

    private func wait(_ condition: () -> Bool) async throws {
        for _ in 0..<500 where !condition() { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertTrue(condition(), "nothing happened")
    }

    private func hasPicture(_ client: RcsClientController) -> Bool {
        client.frameStore.snapshot().buffer != nil
    }

    func testASessionComesBackAndKeepsItsPicture() async throws {
        let (host, link, client) = try await session()
        defer { host.stop() }
        client.isGamingMode = true
        client.setBitrateLimit(4000)
        link.failNext("[offline] device 'x' is offline")
        link.end("[interrupted] timed out")
        try await wait { link.attempts >= 3 }
        XCTAssertTrue(client.state.isReconnecting)
        XCTAssertEqual(client.state.session?.hostName, "h")
        XCTAssertTrue(hasPicture(client))

        link.failNext(nil)
        try await wait { !client.state.isReconnecting }
        guard case .connected = client.state else { return XCTFail("\(client.state)") }
        XCTAssertTrue(hasPicture(client))
        XCTAssertTrue(client.isGamingMode)
        XCTAssertEqual(client.bitrateLimit, 4000)
        // It can happen again.
        link.end("[hostClosed] host shutdown")
        try await wait { client.state.isReconnecting }
        try await wait { !client.state.isReconnecting }
        guard case .connected = client.state else { return XCTFail("\(client.state)") }
        client.disconnect()
        XCTAssertEqual(client.state, .disconnected)
        XCTAssertFalse(hasPicture(client))
    }

    func testARefusalEndsTheAttemptsAtOnce() async throws {
        let (host, link, client) = try await session()
        defer { host.stop() }
        link.failNext("[wrongPassword] host rejected session")
        link.end("[interrupted] timed out")
        try await wait { if case .failed = client.state { return true } else { return false } }
        XCTAssertEqual(client.state, .failed(ConnectionFailure(kind: .wrongPassword, message: "host rejected session")))
        XCTAssertEqual(link.attempts, 2)
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertEqual(link.attempts, 2)
        XCTAssertFalse(hasPicture(client))
    }

    func testSessionsThatWereEndedForAReasonStayEnded() async throws {
        let (host, link, client) = try await session()
        defer { host.stop() }
        link.end("[lockedOut] x")
        try await wait { if case .failed = client.state { return true } else { return false } }
        XCTAssertEqual(link.attempts, 1)
    }

    func testAHostThatStoppedSharingIsLeftAlone() async throws {
        for (reason, returns) in [("[hostStopped] x", false), ("[hostClosed] x", true)] {
            let (host, link, client) = try await session()
            defer { host.stop() }
            link.end(reason)
            try await wait { client.state.session == nil || link.attempts == 2 }
            XCTAssertEqual(client.state.session != nil, returns, reason)
            XCTAssertEqual(link.attempts, returns ? 2 : 1, reason)
            client.disconnect()
        }
    }

    func testSilenceShowsAfterThreeSecondsAndEndsAtOnce() {
        var link = LinkMonitor<Int>()
        // A ping a second is enough. The last change is at 9 s.
        for tick in 0..<100 { XCTAssertFalse(link.isSilent(tick / 10, now: Double(tick) / 10)) }
        for tick in 100..<200 {
            XCTAssertEqual(link.isSilent(9, now: Double(tick) / 10), tick >= 120, "\(tick)")
        }
        XCTAssertFalse(link.isSilent(10, now: 20))
        // The app was suspended.
        XCTAssertFalse(link.isSilent(10, now: 80))
        XCTAssertFalse(link.isSilent(10, now: 81))
    }

    func testCancellingStopsTheAttempts() async throws {
        let (host, link, client) = try await session()
        defer { host.stop() }
        link.failNext("[interrupted] x")
        link.end("[interrupted] x")
        try await wait { link.attempts >= 2 }
        client.disconnect()
        XCTAssertEqual(client.state, .disconnected)
        try await Task.sleep(for: .milliseconds(150))
        let attempts = link.attempts
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertEqual(link.attempts, attempts)
        XCTAssertEqual(client.state, .disconnected)
    }

    func testItGivesUpAfterTheLimit() async throws {
        let (host, link, client) = try await session(limit: 0.6)
        defer { host.stop() }
        link.failNext("[interrupted] timed out")
        link.end("[interrupted] x")
        try await wait { if case .failed = client.state { return true } else { return false } }
        guard case let .failed(failure) = client.state else { return }
        XCTAssertEqual(failure.kind, .gaveUp)
        XCTAssertTrue(failure.message.contains("timed out"))
        XCTAssertGreaterThan(link.attempts, 3)
    }

    /// Everything together: the kinds come from the Rust core, and the host really restarts.
    func testASessionComesBackAfterTheHostRestarts() async throws {
        func startHost(_ address: String) throws -> RcsHost {
            try RcsHost.start(bindAddr: address, token: "private", hostName: "h", width: 64, height: 64, fps: 30,
                              videoCodec: .h264AnnexB, callback: HostEvents())
        }
        var host: RcsHost? = try startHost("127.0.0.1:0")
        let address = "127.0.0.1:\(host!.localPort())"
        var policy = ReconnectPolicy()
        (policy.firstDelay, policy.maxDelay) = (0.1, 0.2)
        let client = RcsClientController(reconnectPolicy: policy)
        func connect(_ password: String) async throws {
            client.connect(serverAddr: address, token: password, clientName: "c", profile: .office, wallpaperKey: "")
            try await wait { client.state != .connecting }
        }
        try await connect("wrong")
        guard case let .failed(failure) = client.state else { return XCTFail("\(client.state)") }
        try XCTSkipIf(failure.kind == .unknown, "RcsFFI.xcframework is older than the kinds; run build-xcframework.sh")
        XCTAssertEqual(failure.kind, .wrongPassword)

        try await connect("private")
        guard case .connected = client.state else { return XCTFail("\(client.state)") }
        // Released without stopping it, as when the app restarts.
        host = nil
        try await wait { client.state.isReconnecting }
        for _ in 0..<100 where host == nil {
            host = try? startHost(address)
            try await Task.sleep(for: .milliseconds(20))
        }
        let restarted = try XCTUnwrap(host)
        defer { restarted.stop() }
        try await wait { !client.state.isReconnecting }
        guard case .connected = client.state else { return XCTFail("\(client.state)") }
        restarted.pushVideoFrame(codec: .h264AnnexB, isKeyframe: true, timestampUs: 1, data: Data([0, 0, 0, 1, 0x65]))
        try await wait { client.metrics.videoFramesReceived > 0 }

        // The user of the host ends it, so there is nothing to come back to.
        restarted.stop()
        try await wait { if case .failed = client.state { return true } else { return false } }
        guard case let .failed(ended) = client.state else { return }
        XCTAssertEqual(ended.kind, .hostStopped)
    }
}
