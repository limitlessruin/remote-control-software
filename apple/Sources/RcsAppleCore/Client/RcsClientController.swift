import CoreGraphics
import CoreVideo
import Foundation
import ImageIO
import RcsFFI
import SwiftUI

#if os(macOS)
import AppKit
#elseif os(iOS)
import UIKit
#endif

public enum WallpaperCache {
    public static var recentKeys: [String] {
        UserDefaults.standard.stringArray(forKey: "rcs.recentKeys") ?? []
    }

    /// Seconds since 1970 of the last successful connection per key.
    public static var recentTimes: [String: Double] {
        UserDefaults.standard.dictionary(forKey: "rcs.recentTimes") as? [String: Double] ?? [:]
    }

    public static func url(for key: String) -> URL? {
        guard !key.isEmpty, key.utf8.count <= 96 else { return nil }
        let directory = URL.applicationSupportDirectory.appending(path: "Wallpapers")
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let filename = key.utf8.map { String(format: "%02x", $0) }.joined()
        return directory.appending(path: filename + ".jpg")
    }
}

public extension FfiConnectionRoute {
    var displayName: String {
        switch self {
        case .direct: return "Direct"
        case .p2pHolePunched: return "P2P"
        case .publicRelay: return "Relay"
        }
    }
}

public enum ClientConnectionState: Equatable {
    case disconnected
    case connecting
    case connected(FfiSessionInfo)
    /// The session was lost and comes back if possible. Its last picture stays on screen.
    case reconnecting(FfiSessionInfo)
    case failed(ConnectionFailure)

    /// The session on screen, also while it is being brought back.
    public var session: FfiSessionInfo? {
        switch self {
        case let .connected(info), let .reconnecting(info): return info
        case .disconnected, .connecting, .failed: return nil
        }
    }

    public var isReconnecting: Bool {
        if case .reconnecting = self { return true }
        return false
    }
}

/// All it takes to connect, and to connect again.
struct ConnectionRequest {
    let profile: RcsProfileChoice
    var maxHeight: UInt32 = 0
    let key: String
    let connector: @Sendable (ConnectCancel, RcsClientCallback) throws -> RcsClient
}

public struct ClientHudMetrics: Equatable {
    public var fps: Double = 0
    public var rttMs: Double = 0
    public var videoFramesReceived: UInt64 = 0
    public var videoFramesDropped: UInt64 = 0
    public var audioFramesReceived: UInt64 = 0
    public var route: FfiConnectionRoute?

    public init() {}
}

public enum RcsProfileChoice: String, CaseIterable, Identifiable {
    case office = "Office"
    case balanced = "Balanced"
    case gaming = "Gaming"

    public var id: String { rawValue }

    public var ffiProfile: FfiStreamProfile {
        switch self {
        case .office: return .office
        case .balanced: return .balanced
        case .gaming: return .gaming
        }
    }

    public var defaultFps: UInt32 {
        switch self {
        case .office: return 60
        case .balanced: return 60
        case .gaming: return 120
        }
    }

    public var defaultBitrateKbps: UInt32 {
        switch self {
        case .office: return 8_000
        case .balanced: return 12_000
        case .gaming: return 20_000
        }
    }
}

private final class ClientCallbackBridge: RcsClientCallback, @unchecked Sendable {
    var wallpaperKey: String?

    func onWallpaper(jpeg: Data) {
        guard let key = wallpaperKey, let url = WallpaperCache.url(for: key),
              let source = CGImageSourceCreateWithData(jpeg as CFData, nil),
              let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              let width = properties[kCGImagePropertyPixelWidth] as? Int, width <= 1280,
              let height = properties[kCGImagePropertyPixelHeight] as? Int, height <= 1280,
              CGImageSourceCreateImageAtIndex(source, 0, nil) != nil else { return }
        try? jpeg.write(to: url, options: .atomic)
    }
    var onStage: ((FfiConnectStage) -> Void)?
    var onVideo: ((FfiVideoFrame) -> Void)?
    var onAudio: ((FfiAudioFrame) -> Void)?
    var onClipboard: ((String) -> Void)?
    var onDisplayInfo: ((FfiDisplayInfo) -> Void)?
    var onDisconnect: ((String) -> Void)?

    func onConnectStage(stage: FfiConnectStage) {
        onStage?(stage)
    }

    func onVideoFrame(frame: FfiVideoFrame) {
        onVideo?(frame)
    }

    func onAudioFrame(frame: FfiAudioFrame) {
        onAudio?(frame)
    }

    func onClipboardText(text: String) {
        onClipboard?(text)
    }

    func onDisplay(info: FfiDisplayInfo) {
        onDisplayInfo?(info)
    }

    func onDisconnected(reason: String) {
        onDisconnect?(reason)
    }
}

@MainActor
public final class RcsClientController: ObservableObject {
    @Published public private(set) var state: ClientConnectionState = .disconnected
    /// Counts connection attempts, so that a late result of an old one can be told apart.
    @Published public private(set) var attempt = 0
    @Published public private(set) var connectStage: FfiConnectStage?
    /// The relay has answered at least once, so a device missing from `onlinePeers` is not registered.
    @Published public private(set) var hasPeerList = false
    private var pendingConnect: ConnectCancel?
    private let reconnectPolicy: ReconnectPolicy
    private var request: ConnectionRequest?
    private var lostAt: ContinuousClock.Instant?
    private var reconnectAttempts = 0
    /// Waits for the next attempt, or for the current one to take too long.
    private var reconnectTimer: Task<Void, Never>?
    private var peerQuery = 0
    @Published public private(set) var metrics = ClientHudMetrics()
    /// Nothing has arrived for some seconds. Everything still works, and it often passes.
    @Published public private(set) var isUnstable = false
    private var link = LinkMonitor<[UInt64]>()
    @Published public private(set) var onlinePeers: [FfiPeerInfo] = []
    @Published public private(set) var isRefreshingPeers: Bool = false
    @Published public private(set) var peerDiscoveryError: String?
    @Published public var isGamingMode = false {
        // The two modes watch the mouse in different ways, so a release could be missed.
        didSet { if isGamingMode != oldValue { releaseHeldInput() } }
    }
    @Published public private(set) var bitrateLimit: UInt32 = 0
    @Published public private(set) var qualityError: String?
    private var sessionProfile = RcsProfileChoice.balanced
    /// The picture height asked for, or 0 for the original size.
    @Published public private(set) var maxHeight: UInt32 = 0

    public func setMaxHeight(_ height: UInt32) {
        guard let client, case .connected(let info) = state, info.canScale else { return }
        do {
            try client.setMaxHeight(height: height)
            maxHeight = height
            remember { $0.maxHeight = .init(value: height, insteadOf: request?.maxHeight ?? 0) }
            qualityError = nil
        } catch {
            qualityError = "发送分辨率请求失败，请重试"
        }
    }

    /// The host's desktop. Nil if the host does not let clients change its size.
    @Published public private(set) var display: FfiDisplayInfo?
    /// The desktop size asked for in this session.
    @Published public private(set) var resolution = FfiResolution.original
    /// The host has not answered the last request yet.
    @Published public private(set) var isChangingResolution = false

    public func setResolution(_ wanted: FfiResolution) {
        guard let client, display != nil, case .connected = state else { return }
        do {
            try client.setResolution(wanted: wanted)
            resolution = wanted
            remember { $0.ffiResolution = wanted }
            isChangingResolution = true
            qualityError = nil
        } catch {
            qualityError = "发送分辨率请求失败，请重试"
        }
    }

    /// Which computer this is, for settings that are kept for each.
    public var deviceKey: String { request?.key ?? "" }

    private func remember(_ change: (inout SessionChoices) -> Void) {
        guard let key = request?.key else { return }
        var choices = SessionChoices.load(key)
        change(&choices)
        choices.save(key)
    }

    /// Ends the session, because the computer is gone after this.
    public func power(_ action: FfiPowerAction) {
        guard let client, case .connected(let info) = state, info.canPower else { return }
        do {
            try client.power(action: action)
        } catch {
            qualityError = "发送电源请求失败，请重试"
            return
        }
        let current = attempt
        Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(300))
            guard let self, self.attempt == current else { return }
            self.disconnect()
        }
    }

    private func displayChanged(_ info: FfiDisplayInfo) {
        let isFirst = display == nil
        display = info
        // After a reconnect the host may be a new one that knows nothing of the choice.
        if isFirst && resolution != .original {
            setResolution(resolution)
            return
        }
        isChangingResolution = false
        qualityError = info.error
    }

    public func setBitrateLimit(_ kbps: UInt32) {
        guard let client, case .connected(let info) = state else { return }
        do {
            try client.updateConfig(fps: info.fps, bitrateKbps: kbps, profile: sessionProfile.ffiProfile)
            bitrateLimit = kbps
            remember { $0.bitrate = .init(value: kbps, insteadOf: sessionProfile.defaultBitrateKbps) }
            qualityError = nil
        } catch {
            qualityError = "发送画质请求失败，请重试"
        }
    }

    @Published public var isAudioMuted: Bool = false
    @Published public var swapCommandAndControl: Bool = true {
        // Keys held now would be released as other keys.
        didSet { if swapCommandAndControl != oldValue { releaseHeldInput() } }
    }
    /// A Mac has its cursor in the picture, Windows leaves it out. Their system shortcuts differ too.
    @Published public var hostIsMac = false
    private var heldInputs = HeldInputs()
    @Published public private(set) var lastClipboardNotice: String?

    public let frameStore = MetalFrameStore()

    private let decoder = H264VideoToolboxDecoder()
    private let audioPlayer = PcmAudioPlayer()
    private let gamepadMonitor = GamepadMonitor()

    private var client: RcsClient?
    private var earlyDisplay: FfiDisplayInfo?
    private var callbackBridge: ClientCallbackBridge?
    private var statsTimer: Timer?

    private static let maxClipboardUtf8Bytes = 1_048_576
    private var lastClipboardChangeCount: Int = 0
    private var lastSyncedClipboardText: String?

    // Rolling decoded FPS counter (accessed from VideoToolbox decode callback + MainActor timer)
    private let fpsLock = NSLock()
    private var decodedFramesSinceTick: UInt64 = 0
    private var lastTickTime: CFAbsoluteTime = CFAbsoluteTimeGetCurrent()

    public init(reconnectPolicy: ReconnectPolicy = ReconnectPolicy()) {
        self.reconnectPolicy = reconnectPolicy
        decoder.onFrameDecoded = { [weak self] pixelBuffer, _ in
            guard let self else { return }
            self.frameStore.update(pixelBuffer: pixelBuffer)
            self.fpsLock.lock()
            self.decodedFramesSinceTick += 1
            self.fpsLock.unlock()
        }

        decoder.onNeedsKeyframe = { [weak self] in
            Task { @MainActor [weak self] in
                self?.requestKeyframe()
            }
        }

        gamepadMonitor.onGamepadEvent = { [weak self] event in
            Task { @MainActor [weak self] in
                self?.sendInput(event)
            }
        }
    }

    public var videoSize: CGSize {
        let decodedSize = frameStore.currentVideoSize()
        if decodedSize.width > 0 && decodedSize.height > 0 {
            return decodedSize
        }
        if let info = state.session {
            return CGSize(width: CGFloat(info.width), height: CGFloat(info.height))
        }
        return CGSize(width: 1920, height: 1080)
    }

    public var activeRoute: FfiConnectionRoute? {
        // A session that started through the relay can find a direct path later.
        metrics.route ?? state.session?.route
    }

    public func listOnlinePeers(relayAddr: String, token: String) async throws -> [FfiPeerInfo] {
        let trimmedRelay = relayAddr.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedRelay.isEmpty else {
            throw RcsError.InvalidArgument(msg: "Please enter a relay server address (e.g. IP:29600)")
        }
        return try await Task.detached(priority: .userInitiated) {
            try RcsFFI.listOnlinePeers(relayAddr: trimmedRelay, token: token)
        }.value
    }

    /// Call when the relay or password changes; answers to earlier queries are then ignored.
    public func forgetPeers() {
        peerQuery += 1
        onlinePeers = []
        hasPeerList = false
        isRefreshingPeers = false
        peerDiscoveryError = nil
    }

    public func refreshOnlinePeers(relayAddr: String, token: String) {
        let trimmedRelay = relayAddr.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedRelay.isEmpty else {
            peerDiscoveryError = "Please enter a public relay server address (e.g. IP:29600)"
            onlinePeers = []
            return
        }

        isRefreshingPeers = true
        peerQuery += 1
        let query = peerQuery

        Task { [weak self] in
            guard let self else { return }
            do {
                let peers = try await self.listOnlinePeers(relayAddr: trimmedRelay, token: token)
                guard query == self.peerQuery else { return }
                self.onlinePeers = peers
                self.hasPeerList = true
                self.peerDiscoveryError = nil
                self.isRefreshingPeers = false
            } catch {
                guard query == self.peerQuery else { return }
                self.peerDiscoveryError = error.localizedDescription
                self.isRefreshingPeers = false
            }
        }
    }

    public func connect(
        serverAddr: String,
        token: String,
        clientName: String,
        profile: RcsProfileChoice,
        maxHeight: UInt32 = 0,
        wallpaperKey: String? = nil
    ) {
        disconnect()
        let trimmedAddr = serverAddr.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedAddr.isEmpty else {
            fail("Please enter a host address (e.g. 100.112.200.79:29500)")
            return
        }

        start(ConnectionRequest(profile: profile, maxHeight: maxHeight, key: wallpaperKey ?? "addr:" + trimmedAddr) { cancel, bridge in
            try RcsClient.connect(
                serverAddr: trimmedAddr,
                token: token,
                clientName: clientName,
                profile: profile.ffiProfile,
                cancel: cancel,
                callback: bridge
            )
        })
    }

    public func connectViaRelay(
        relayAddr: String,
        relayToken: String,
        deviceId: String,
        token: String,
        clientName: String? = nil,
        profile: RcsProfileChoice,
        maxHeight: UInt32 = 0,
        forceRelay: Bool = false,
        wallpaperKey: String? = nil
    ) {
        disconnect()
        let trimmedRelay = relayAddr.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedDeviceId = deviceId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedRelay.isEmpty else {
            fail("Please enter a public relay server address (e.g. IP:29600)")
            return
        }
        guard !trimmedDeviceId.isEmpty else {
            fail("Please enter a target Device ID (e.g. 123-456-789)")
            return
        }

        let trimmedName = clientName?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let resolvedName = trimmedName.isEmpty ? Self.defaultClientName() : trimmedName

        start(ConnectionRequest(profile: profile, maxHeight: maxHeight, key: wallpaperKey ?? "id:" + trimmedDeviceId) { cancel, bridge in
            try RcsClient.connectViaRelay(
                relayAddr: trimmedRelay,
                relayToken: relayToken,
                targetDeviceId: trimmedDeviceId,
                token: token,
                clientName: resolvedName,
                profile: profile.ffiProfile,
                forceRelay: forceRelay,
                cancel: cancel,
                callback: bridge
            )
        })
    }

    private func fail(_ message: String) {
        state = .failed(ConnectionFailure(kind: .unknown, message: message))
    }

    func start(_ request: ConnectionRequest) {
        self.request = request
        let profile = request.profile
        state = .connecting
        sessionProfile = profile
        let choices = SessionChoices.load(request.key)
        bitrateLimit = SessionChoices.current(choices.bitrate, setting: profile.defaultBitrateKbps)
        maxHeight = SessionChoices.current(choices.maxHeight, setting: request.maxHeight)
        resolution = choices.ffiResolution
        qualityError = nil
        #if os(iOS)
        // iPadOS does not lock the pointer here, so relative motion would drift away from the
        // host cursor. Start with absolute positioning; the session menu can still switch modes.
        isGamingMode = false
        #else
        isGamingMode = (profile == .gaming)
        #endif
        frameStore.clear()
        open(request)
    }

    private func open(_ request: ConnectionRequest) {
        attempt += 1
        display = nil
        earlyDisplay = nil
        isChangingResolution = false
        let current = attempt
        let key = request.key
        let connector = request.connector
        let cancel = ConnectCancel()
        pendingConnect = cancel
        connectStage = nil

        let bridge = ClientCallbackBridge()
        bridge.wallpaperKey = key
        let decoderRef = decoder
        let audioRef = audioPlayer

        bridge.onStage = { [weak self] stage in
            Task { @MainActor [weak self] in
                guard let self, self.attempt == current, self.isOpening else { return }
                self.connectStage = stage
            }
        }

        bridge.onVideo = { [weak self] frame in
            guard let self else { return }
            guard frame.codec == .h264AnnexB else { return }
            decoderRef.decode(
                annexB: frame.data,
                timestampUs: frame.timestampUs,
                isKeyframeHint: frame.isKeyframe
            )
            _ = self
        }

        bridge.onAudio = { [weak self] frame in
            guard let self else { return }
            guard frame.codec == .pcmS16Le48kStereo else { return }
            // Check mute flag without hopping to MainActor on every 10ms audio packet
            if !self.audioMutedAtomic {
                audioRef.enqueuePcmS16Le(frame.data)
            }
        }

        bridge.onClipboard = { [weak self] text in
            Task { @MainActor [weak self] in
                self?.applyIncomingClipboard(text)
            }
        }

        bridge.onDisplayInfo = { [weak self] info in
            Task { @MainActor [weak self] in
                guard let self, self.attempt == current else { return }
                // It can arrive before the connection is reported as open.
                if self.client == nil { self.earlyDisplay = info } else { self.displayChanged(info) }
            }
        }

        bridge.onDisconnect = { [weak self] reason in
            Task { @MainActor [weak self] in
                guard let self, self.attempt == current else { return }
                if case let .connected(info) = self.state {
                    self.sessionLost(info, ConnectionFailure(coded: reason))
                }
            }
        }

        self.callbackBridge = bridge

        Task.detached(priority: .userInitiated) {
            do {
                let connectedClient = try connector(cancel, bridge)
                let info = connectedClient.sessionInfo()
                await MainActor.run { [weak self] in
                    guard let self, self.attempt == current, self.isOpening else {
                        connectedClient.disconnect()
                        return
                    }
                    let isBack = self.state.isReconnecting
                    self.endReconnecting()
                    self.pendingConnect = nil
                    self.client = connectedClient
                    let recent = WallpaperCache.recentKeys.filter { $0 != key }
                    let keys = Array(([key] + recent).prefix(20))
                    UserDefaults.standard.set(keys, forKey: "rcs.recentKeys")
                    var times = WallpaperCache.recentTimes.filter { keys.contains($0.key) }
                    times[key] = Date().timeIntervalSince1970
                    UserDefaults.standard.set(times, forKey: "rcs.recentTimes")
                    self.state = .connected(info)
                    self.captureClipboardBaseline()
                    self.audioPlayer.start()
                    self.gamepadMonitor.start()
                    self.startStatsTimer()
                    if self.bitrateLimit != request.profile.defaultBitrateKbps {
                        self.setBitrateLimit(self.bitrateLimit)
                    }
                    if self.maxHeight != 0 { self.setMaxHeight(self.maxHeight) }
                    if let info = self.earlyDisplay {
                        self.earlyDisplay = nil
                        self.displayChanged(info)
                    }
                    try? connectedClient.requestKeyframe()
                }
            } catch {
                await MainActor.run { [weak self] in
                    guard let self, self.attempt == current, self.isOpening else { return }
                    var failure = ConnectionFailure(error)
                    if self.state.isReconnecting {
                        // The user's own cancelling ends the attempt before this, so it was the timer.
                        if failure.kind == .cancelled {
                            failure = ConnectionFailure(kind: .interrupted, message: "对方没有及时回应")
                        }
                        self.tryAgain(after: failure)
                    } else {
                        self.teardownSession()
                        self.state = .failed(failure)
                    }
                }
            }
        }
    }

    /// Whether the result of an attempt is still wanted.
    private var isOpening: Bool {
        client == nil && (state == .connecting || state.isReconnecting)
    }

    // MARK: - Reconnecting

    /// Keeps the last picture and the settings of the session, and stops everything else.
    private func sessionLost(_ info: FfiSessionInfo, _ failure: ConnectionFailure) {
        releaseHeldInput()
        closeClient()
        state = .reconnecting(info)
        lostAt = .now
        reconnectAttempts = 0
        tryAgain(after: failure)
    }

    private func tryAgain(after failure: ConnectionFailure) {
        reconnectTimer?.cancel()
        let elapsed = lostAt.map { ContinuousClock.now - $0 } ?? .zero
        let seconds = elapsed / .seconds(1)
        guard let request,
              let delay = reconnectPolicy.delay(after: failure.kind, attempts: reconnectAttempts, elapsed: seconds)
        else {
            teardownSession()
            state = .failed(ReconnectPolicy.final(failure))
            return
        }
        reconnectAttempts += 1
        let patience = min(reconnectPolicy.patience, reconnectPolicy.limit - seconds - delay)
        reconnectTimer = Task { [weak self] in
            try? await Task.sleep(for: .seconds(delay))
            guard let self, !Task.isCancelled else { return }
            self.open(request)
            let cancel = self.pendingConnect
            try? await Task.sleep(for: .seconds(patience))
            guard !Task.isCancelled else { return }
            cancel?.cancel()
        }
    }

    private func endReconnecting() {
        reconnectTimer?.cancel()
        reconnectTimer = nil
        lostAt = nil
    }

    public static func defaultClientName() -> String {
        #if os(macOS)
        return Host.current().localizedName ?? "Mac Client"
        #elseif os(iOS)
        return UIDevice.current.name
        #else
        return "Apple Client"
        #endif
    }

    // Lock-free-ish audio mute mirror for audio callback thread
    private let muteLock = NSLock()
    private var _audioMutedStorage = false
    private var audioMutedAtomic: Bool {
        muteLock.lock()
        let v = _audioMutedStorage
        muteLock.unlock()
        return v
    }

    public func setAudioMuted(_ muted: Bool) {
        isAudioMuted = muted
        muteLock.lock()
        _audioMutedStorage = muted
        muteLock.unlock()
    }

    public func disconnect() {
        teardownSession()
        state = .disconnected
    }

    private func teardownSession() {
        endReconnecting()
        request = nil
        closeClient()
        frameStore.clear()
        isGamingMode = false
    }

    private func closeClient() {
        pendingConnect?.cancel()
        pendingConnect = nil
        connectStage = nil
        statsTimer?.invalidate()
        statsTimer = nil
        gamepadMonitor.stop()
        audioPlayer.stop()
        decoder.invalidate()

        if let activeClient = client {
            activeClient.disconnect()
            client = nil
            // Releasing it waits a moment for the host to be told, which must not hold up the app.
            Task.detached { withExtendedLifetime(activeClient) {} }
        }
        heldInputs = HeldInputs()
        callbackBridge = nil
        lastSyncedClipboardText = nil
        metrics = ClientHudMetrics()
        link = LinkMonitor()
        isUnstable = false
    }

    public func sendInput(_ event: FfiInputEvent) {
        guard let client, heldInputs.update(event) else { return }
        try? client.sendInput(event: event)
    }

    /// Call when releases may no longer arrive here, such as when the window loses focus.
    public func releaseHeldInput() {
        sendReleases(heldInputs.release())
    }

    /// macOS does not report the release of a key while Command is held.
    public func releaseHeldOrdinaryKeys() {
        sendReleases(heldInputs.release(where: HeldInputs.isOrdinaryKey))
    }

    private func sendReleases(_ events: [FfiInputEvent]) {
        for event in events { try? client?.sendInput(event: event) }
    }

    public func sendMouseMoveAbsolute(x: Float, y: Float) {
        sendInput(.mouseMoveAbsolute(
            x: min(max(x, 0.0), 1.0),
            y: min(max(y, 0.0), 1.0)
        ))
    }

    public func sendMouseMoveRelative(dx: Int32, dy: Int32) {
        guard dx != 0 || dy != 0 else { return }
        sendInput(.mouseMoveRelative(dx: dx, dy: dy))
    }

    public func sendMouseButton(_ button: FfiMouseButton, pressed: Bool) {
        sendInput(.mouseButton(button: button, pressed: pressed))
    }

    public func sendMouseWheel(dx: Int32, dy: Int32) {
        guard dx != 0 || dy != 0 else { return }
        sendInput(.mouseWheel(dx: dx, dy: dy))
    }

    public func sendKey(hidUsage: UInt16, pressed: Bool) {
        let mapped = HidKeyMapper.applyModifierSwap(
            hid: hidUsage,
            swapCommandAndControl: swapCommandAndControl
        )
        sendInput(.key(hidUsage: mapped, pressed: pressed))
    }

    public func requestKeyframe() {
        try? client?.requestKeyframe()
    }

    public func sendLocalClipboard() {
        #if os(macOS)
        lastClipboardChangeCount = NSPasteboard.general.changeCount
        if let str = NSPasteboard.general.string(forType: .string),
           !str.isEmpty,
           str.utf8.count <= Self.maxClipboardUtf8Bytes
        {
            lastSyncedClipboardText = str
            try? client?.sendClipboard(text: str)
            lastClipboardNotice = "Sent clipboard (\(str.count) chars)"
        }
        #elseif os(iOS)
        lastClipboardChangeCount = UIPasteboard.general.changeCount
        if let str = UIPasteboard.general.string,
           !str.isEmpty,
           str.utf8.count <= Self.maxClipboardUtf8Bytes
        {
            lastSyncedClipboardText = str
            try? client?.sendClipboard(text: str)
            lastClipboardNotice = "Sent clipboard (\(str.count) chars)"
        }
        #endif
    }

    private func captureClipboardBaseline() {
        #if os(macOS)
        lastClipboardChangeCount = NSPasteboard.general.changeCount
        lastSyncedClipboardText = NSPasteboard.general.string(forType: .string)
        #elseif os(iOS)
        // Avoid reading UIPasteboard.general.string on connect so iOS 16+ does not show an unsolicited paste banner.
        lastClipboardChangeCount = UIPasteboard.general.changeCount
        lastSyncedClipboardText = nil
        #endif
    }

    private func pollLocalClipboardIfNeeded() {
        guard let client else { return }
        #if os(macOS)
        let currentCount = NSPasteboard.general.changeCount
        guard currentCount != lastClipboardChangeCount else { return }
        lastClipboardChangeCount = currentCount
        guard let str = NSPasteboard.general.string(forType: .string),
              !str.isEmpty,
              str.utf8.count <= Self.maxClipboardUtf8Bytes,
              str != lastSyncedClipboardText
        else { return }
        lastSyncedClipboardText = str
        try? client.sendClipboard(text: str)
        lastClipboardNotice = "Synced clipboard (\(str.count) chars)"
        #elseif os(iOS)
        guard UIApplication.shared.applicationState == .active else { return }
        let currentCount = UIPasteboard.general.changeCount
        guard currentCount != lastClipboardChangeCount else { return }
        lastClipboardChangeCount = currentCount
        guard UIPasteboard.general.hasStrings else { return }
        guard let str = UIPasteboard.general.string,
              !str.isEmpty,
              str.utf8.count <= Self.maxClipboardUtf8Bytes,
              str != lastSyncedClipboardText
        else { return }
        lastSyncedClipboardText = str
        try? client.sendClipboard(text: str)
        lastClipboardNotice = "Synced clipboard (\(str.count) chars)"
        #endif
    }

    private func applyIncomingClipboard(_ text: String) {
        guard !text.isEmpty,
              text.utf8.count <= Self.maxClipboardUtf8Bytes,
              text != lastSyncedClipboardText
        else { return }
        #if os(macOS)
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        lastClipboardChangeCount = NSPasteboard.general.changeCount
        #elseif os(iOS)
        UIPasteboard.general.string = text
        lastClipboardChangeCount = UIPasteboard.general.changeCount
        #endif
        lastSyncedClipboardText = text
        lastClipboardNotice = "Received clipboard (\(text.count) chars)"
    }

    private func startStatsTimer() {
        statsTimer?.invalidate()
        fpsLock.lock()
        decodedFramesSinceTick = 0
        lastTickTime = CFAbsoluteTimeGetCurrent()
        fpsLock.unlock()

        statsTimer = Timer.scheduledTimer(withTimeInterval: 0.3, repeats: true) { [weak self] _ in
            Task { @MainActor [weak self] in
                self?.refreshMetrics()
                self?.pollLocalClipboardIfNeeded()
            }
        }
    }

    private func refreshMetrics() {
        guard let client else { return }
        let s = client.stats()
        let now = CFAbsoluteTimeGetCurrent()

        fpsLock.lock()
        let elapsed = max(0.001, now - lastTickTime)
        let frames = decodedFramesSinceTick
        decodedFramesSinceTick = 0
        lastTickTime = now
        fpsLock.unlock()

        var next = ClientHudMetrics()
        // Each answer to a ping changes the round-trip time.
        let received = [s.rttUs, s.videoFramesReceived, s.videoFramesDropped, s.audioFramesReceived]
        let silent = link.isSilent(received, now: ProcessInfo.processInfo.systemUptime)
        if silent != isUnstable { isUnstable = silent }

        next.fps = Double(frames) / elapsed
        next.rttMs = Double(s.rttUs) / 1000.0
        next.videoFramesReceived = s.videoFramesReceived
        next.videoFramesDropped = s.videoFramesDropped
        next.audioFramesReceived = s.audioFramesReceived
        next.route = s.route
        metrics = next
    }
}
