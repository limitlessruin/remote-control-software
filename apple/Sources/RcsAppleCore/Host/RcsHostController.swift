#if os(macOS)
import AppKit
import Darwin
import Foundation
import ImageIO
import RcsFFI
import SwiftUI

public struct ConnectedClientPeer: Identifiable, Equatable {
    public let id: String
    public let peerAddr: String
    public let clientName: String
    public let profile: FfiStreamProfile

    public init(peerAddr: String, clientName: String, profile: FfiStreamProfile) {
        self.id = peerAddr
        self.peerAddr = peerAddr
        self.clientName = clientName
        self.profile = profile
    }
}

private final class HostCallbackBridge: RcsHostCallback, @unchecked Sendable {
    var onConnect: ((String, String, FfiStreamProfile) -> Void)?
    var onDisconnect: ((String) -> Void)?
    var onInputEvent: ((FfiInputEvent) -> Void)?
    var onKeyframeRequest: (() -> Void)?
    var onClipboard: ((String) -> Void)?

    func onClientConnected(peerAddr: String, clientName: String, profile: FfiStreamProfile) {
        onConnect?(peerAddr, clientName, profile)
    }

    func onClientDisconnected(peerAddr: String) {
        onDisconnect?(peerAddr)
    }

    func onInput(event: FfiInputEvent) {
        onInputEvent?(event)
    }

    func onRequestKeyframe() {
        onKeyframeRequest?()
    }

    func onClipboardText(text: String) {
        onClipboard?(text)
    }

    func onPower(action: FfiPowerAction) {
        // The client says goodbye first, so it does not try to reconnect.
        DispatchQueue.global().asyncAfter(deadline: .now() + 1.5) {
            let process = Process()
            switch action {
            case .sleep:
                process.executableURL = URL(fileURLWithPath: "/usr/bin/pmset")
                process.arguments = ["sleepnow"]
            case .restart:
                // Programs are asked to quit, so unsaved work is not lost.
                process.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
                process.arguments = ["-e", "tell application \"System Events\" to restart"]
            }
            try? process.run()
        }
    }
}

@MainActor
public final class RcsHostController: ObservableObject {
    public static let deviceIdDefaultsKey = "rcs.host.deviceId"

    @Published public private(set) var isRunning = false
    @Published public private(set) var boundPort: UInt16 = 0
    @Published public private(set) var deviceId: String
    @Published public private(set) var activeRelayAddr: String?
    @Published public private(set) var captureResolution: String = "-"
    @Published public private(set) var encodedFps: Double = 0
    @Published public private(set) var connectedClients: [ConnectedClientPeer] = []
    @Published public private(set) var statusMessage: String = "Stopped"
    @Published public private(set) var errorMessage: String?
    @Published public private(set) var hasScreenRecordingPermission = ScreenCaptureHost.hasScreenCapturePermission()
    @Published public private(set) var hasAccessibilityPermission = CGEventInputInjector.hasAccessibilityPermission()
    @Published public private(set) var localAddresses: [String] = []

    private var host: RcsHost?
    private var callbackBridge: HostCallbackBridge?
    private var captureHost: ScreenCaptureHost?
    private var encoder: H264VideoToolboxEncoder?
    private var refiner: StillFrameRefiner?
    private let inputInjector = CGEventInputInjector()

    private let fpsLock = NSLock()
    private var encodedFrameCount: UInt64 = 0
    private var lastFpsTick: CFAbsoluteTime = CFAbsoluteTimeGetCurrent()
    private var statsTimer: Timer?

    private func sendWallpaper(to peer: String) {
        guard let screen = NSScreen.screens.first,
              let url = NSWorkspace.shared.desktopImageURL(for: screen),
              url.isFileURL, let host else { return }
        Task {
            let jpeg = await Task.detached(priority: .utility) { () -> Data? in
                let options: [CFString: Any] = [
                    kCGImageSourceCreateThumbnailFromImageAlways: true,
                    kCGImageSourceCreateThumbnailWithTransform: true,
                    kCGImageSourceThumbnailMaxPixelSize: 1280
                ]
                guard let source = CGImageSourceCreateWithURL(url as CFURL, nil),
                      let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
                else { return nil }
                let data = NSMutableData()
                guard let destination = CGImageDestinationCreateWithData(
                    data as CFMutableData, "public.jpeg" as CFString, 1, nil
                ) else { return nil }
                let quality = [kCGImageDestinationLossyCompressionQuality: 0.76]
                CGImageDestinationAddImage(destination, image, quality as CFDictionary)
                guard CGImageDestinationFinalize(destination) else { return nil }
                return data as Data
            }.value
            if let jpeg, self.host === host {
                host.sendWallpaper(peerAddr: peer, jpeg: jpeg)
            }
        }
    }

    private static let maxClipboardUtf8Bytes = 1_048_576
    private var lastClipboardChangeCount: Int = NSPasteboard.general.changeCount
    private var lastSyncedClipboardText: String?

    public init(defaults: UserDefaults = .standard) {
        self.deviceId = Self.loadOrGenerateDeviceId(defaults: defaults)
        refreshPermissions()
        localAddresses = Self.discoverIPv4Addresses()
    }

    public static func loadOrGenerateDeviceId(defaults: UserDefaults = .standard) -> String {
        if let existing = defaults.string(forKey: deviceIdDefaultsKey)?
            .trimmingCharacters(in: .whitespacesAndNewlines),
           !existing.isEmpty
        {
            return existing
        }
        let code = UInt32.random(in: 100_000_000...999_999_999)
        let formatted = String(
            format: "%03u-%03u-%03u",
            code / 1_000_000,
            (code / 1_000) % 1_000,
            code % 1_000
        )
        defaults.set(formatted, forKey: deviceIdDefaultsKey)
        return formatted
    }

    public func refreshPermissions() {
        hasScreenRecordingPermission = ScreenCaptureHost.hasScreenCapturePermission()
        hasAccessibilityPermission = CGEventInputInjector.hasAccessibilityPermission()
    }

    public func requestPermissions() {
        ScreenCaptureHost.requestScreenCapturePermission()
        CGEventInputInjector.promptAccessibilityPermission()
        refreshPermissions()
        // macOS only shows its own prompts once, so open the pane for whatever is still missing.
        let pane: String
        if !hasScreenRecordingPermission {
            pane = "Privacy_ScreenCapture"
        } else if !hasAccessibilityPermission {
            pane = "Privacy_Accessibility"
        } else {
            return
        }
        if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?\(pane)") {
            NSWorkspace.shared.open(url)
        }
    }

    public func startHost(
        bindAddr: String,
        token: String,
        hostName: String,
        fps: Int,
        bitrateKbps: Int,
        captureAudio: Bool,
        relayAddr: String? = nil,
        relayToken: String = ""
    ) {
        guard !isRunning else { return }
        errorMessage = nil
        let trimmedRelay = relayAddr?.trimmingCharacters(in: .whitespacesAndNewlines)
        let effectiveRelay = (trimmedRelay?.isEmpty == false) ? trimmedRelay : nil
        statusMessage = effectiveRelay != nil
            ? "Starting capture, QUIC listener & relay registration..."
            : "Starting capture & QUIC listener..."
        refreshPermissions()
        localAddresses = Self.discoverIPv4Addresses()

        let currentDeviceId = deviceId

        Task { [weak self] in
            guard let self else { return }
            do {
                let scHost = ScreenCaptureHost()
                let dims = try await scHost.start(fps: fps, captureAudio: captureAudio)
                let enc = try H264VideoToolboxEncoder(
                    width: Int32(dims.width),
                    height: Int32(dims.height),
                    fps: Int32(fps),
                    bitrateKbps: Int32(bitrateKbps)
                )

                let refiner = StillFrameRefiner { [weak enc] in enc?.encode(pixelBuffer: $0, presentationTimeStamp: $1) }

                let bridge = HostCallbackBridge()
                let injector = inputInjector

                bridge.onConnect = { [weak self] peerAddr, clientName, profile in
                    enc.forceNextKeyframe()
                    refiner.refresh()
                    Task { @MainActor [weak self] in
                        guard let self else { return }
                        self.sendWallpaper(to: peerAddr)
                        let wasEmpty = self.connectedClients.isEmpty
                        self.connectedClients.removeAll { $0.peerAddr == peerAddr }
                        self.connectedClients.append(
                            ConnectedClientPeer(peerAddr: peerAddr, clientName: clientName, profile: profile)
                        )
                        if wasEmpty {
                            self.refreshClipboardBaseline()
                        }
                    }
                }
                bridge.onDisconnect = { [weak self] peerAddr in
                    Task { @MainActor [weak self] in
                        self?.connectedClients.removeAll { $0.peerAddr == peerAddr }
                    }
                }
                injector.selectDisplay(scHost.displayID)
                bridge.onInputEvent = { [weak self, weak scHost] event in
                    guard case .nextDisplay = event else {
                        injector.inject(event)
                        return
                    }
                    Task { @MainActor [weak self, weak scHost] in
                        guard let self, let scHost, self.captureHost === scHost else { return }
                        do {
                            if let id = try await scHost.nextDisplay(), self.captureHost === scHost {
                                injector.selectDisplay(id)
                                enc.forceNextKeyframe()
                            }
                        } catch {
                            self.errorMessage = "切换显示器失败 " + error.localizedDescription
                        }
                    }
                }
                bridge.onKeyframeRequest = {
                    enc.forceNextKeyframe()
                    refiner.refresh()
                }
                bridge.onClipboard = { [weak self] text in
                    Task { @MainActor [weak self] in
                        self?.applyIncomingClipboard(text)
                    }
                }

                let rcsHost = try RcsHost.startWithRelay(
                    bindAddr: bindAddr,
                    token: token,
                    hostName: hostName,
                    width: UInt32(dims.width),
                    height: UInt32(dims.height),
                    fps: UInt32(fps),
                    videoCodec: .h264AnnexB,
                    relayAddr: effectiveRelay,
                    relayToken: relayToken,
                    deviceId: currentDeviceId,
                    callback: bridge
                )

                // The configured bitrate is the upper limit; slower connections get less.
                rcsHost.setMaxVideoBitrateKbps(kbps: UInt32(max(500, bitrateKbps)))

                enc.onEncodedFrame = { [weak self] annexB, isKeyframe, tsUs in
                    rcsHost.pushVideoFrame(
                        codec: .h264AnnexB,
                        isKeyframe: isKeyframe,
                        timestampUs: tsUs,
                        data: annexB
                    )
                    // A keyframe starts out blurry again.
                    if isKeyframe { refiner.refresh() }
                    guard let self else { return }
                    self.fpsLock.lock()
                    self.encodedFrameCount += 1
                    self.fpsLock.unlock()
                }

                refiner.beforeEncode = {
                    enc.setMaxHeight(rcsHost.videoMaxHeight())
                    enc.setBitrate(kbps: Int32(clamping: rcsHost.videoBitrateKbps()))
                }
                scHost.onVideoPixelBuffer = { pixelBuffer, pts in
                    refiner.push(pixelBuffer, pts: pts)
                }

                scHost.onAudioPcmFrame = { pcmData, tsUs in
                    rcsHost.pushAudioFrame(
                        codec: .pcmS16Le48kStereo,
                        timestampUs: tsUs,
                        data: pcmData
                    )
                }

                scHost.onError = { [weak self] err in
                    Task { @MainActor [weak self] in
                        self?.errorMessage = "ScreenCaptureKit error: \(err.localizedDescription)"
                        self?.stopHost()
                    }
                }

                self.host = rcsHost
                self.callbackBridge = bridge
                self.captureHost = scHost
                self.encoder = enc
                self.refiner = refiner
                self.boundPort = rcsHost.localPort()
                self.activeRelayAddr = effectiveRelay
                self.captureResolution = "\(dims.width)×\(dims.height)"
                self.isRunning = true
                if let effectiveRelay {
                    self.statusMessage = "Listening :\(self.boundPort) · Relay \(effectiveRelay)"
                } else {
                    self.statusMessage = "Listening on port \(self.boundPort)"
                }
                self.startStatsTimer()
            } catch {
                self.errorMessage = error.localizedDescription
                self.statusMessage = "Failed to start"
                await self.cleanupHost()
            }
        }
    }

    public func stopHost() {
        Task {
            await cleanupHost()
            statusMessage = "Stopped"
        }
    }

    public func broadcastLocalClipboard() {
        guard let host else { return }
        lastClipboardChangeCount = NSPasteboard.general.changeCount
        if let text = NSPasteboard.general.string(forType: .string),
           !text.isEmpty,
           text.utf8.count <= Self.maxClipboardUtf8Bytes
        {
            lastSyncedClipboardText = text
            host.broadcastClipboard(text: text)
        }
    }

    private func refreshClipboardBaseline() {
        lastClipboardChangeCount = NSPasteboard.general.changeCount
        lastSyncedClipboardText = NSPasteboard.general.string(forType: .string)
    }

    private func applyIncomingClipboard(_ text: String) {
        guard !text.isEmpty,
              text.utf8.count <= Self.maxClipboardUtf8Bytes,
              text != lastSyncedClipboardText
        else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        lastClipboardChangeCount = NSPasteboard.general.changeCount
        lastSyncedClipboardText = text
    }

    private func pollLocalClipboardIfNeeded() {
        guard let host else { return }
        guard !connectedClients.isEmpty else {
            lastClipboardChangeCount = NSPasteboard.general.changeCount
            return
        }
        let currentCount = NSPasteboard.general.changeCount
        guard currentCount != lastClipboardChangeCount else { return }
        lastClipboardChangeCount = currentCount

        guard let text = NSPasteboard.general.string(forType: .string),
              !text.isEmpty,
              text.utf8.count <= Self.maxClipboardUtf8Bytes,
              text != lastSyncedClipboardText
        else { return }

        lastSyncedClipboardText = text
        host.broadcastClipboard(text: text)
    }

    private func cleanupHost() async {
        statsTimer?.invalidate()
        statsTimer = nil
        lastSyncedClipboardText = nil
        if let captureHost {
            await captureHost.stop()
            self.captureHost = nil
        }
        refiner?.stop()
        refiner = nil
        encoder?.invalidate()
        encoder = nil
        host?.stop()
        host = nil
        callbackBridge = nil
        connectedClients.removeAll()
        isRunning = false
        encodedFps = 0
        boundPort = 0
        activeRelayAddr = nil
    }

    private func startStatsTimer() {
        statsTimer?.invalidate()
        refreshClipboardBaseline()
        fpsLock.lock()
        encodedFrameCount = 0
        lastFpsTick = CFAbsoluteTimeGetCurrent()
        fpsLock.unlock()

        statsTimer = Timer.scheduledTimer(withTimeInterval: 0.3, repeats: true) { [weak self] _ in
            Task { @MainActor [weak self] in
                self?.refreshEncodeFps()
                self?.pollLocalClipboardIfNeeded()
            }
        }
    }

    private func refreshEncodeFps() {
        let now = CFAbsoluteTimeGetCurrent()
        fpsLock.lock()
        let dt = max(0.001, now - lastFpsTick)
        let count = encodedFrameCount
        encodedFrameCount = 0
        lastFpsTick = now
        fpsLock.unlock()
        encodedFps = Double(count) / dt
    }

    private static func discoverIPv4Addresses() -> [String] {
        var results: [String] = []
        var ifaddr: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&ifaddr) == 0, let first = ifaddr else { return results }
        defer { freeifaddrs(ifaddr) }

        var ptr: UnsafeMutablePointer<ifaddrs>? = first
        while let current = ptr {
            let addr = current.pointee.ifa_addr
            if let addr, addr.pointee.sa_family == UInt8(AF_INET) {
                let name = String(cString: current.pointee.ifa_name)
                var hostBuf = [CChar](repeating: 0, count: Int(NI_MAXHOST))
                if getnameinfo(
                    addr,
                    socklen_t(addr.pointee.sa_len),
                    &hostBuf,
                    socklen_t(hostBuf.count),
                    nil,
                    0,
                    NI_NUMERICHOST
                ) == 0 {
                    let ip = String(cString: hostBuf)
                    if ip != "127.0.0.1" {
                        results.append("\(name): \(ip)")
                    }
                }
            }
            ptr = current.pointee.ifa_next
        }
        return results
    }
}
#endif
