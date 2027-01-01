import Combine
import Foundation
import RcsAppleCore
import RcsFFI
import SwiftUI
import WebKit
#if os(macOS)
import ServiceManagement
#endif

#if os(macOS)
import AppKit
#elseif os(iOS)
import UIKit
#endif

// MARK: - Wire DTOs matching ui/src/types.ts

private struct BridgeStatePayload: Encodable {
    var recentKeys: [String] = []
    let recentTimes: [String: Double]
    let hasPeerList: Bool
    let platform: String
    let config: BridgeConfig
    let onlinePeers: [BridgePeer]
    let savedDevices: [BridgeSavedDevice]
    let isRefreshing: Bool
    let discoveryError: String?
    let host: BridgeHostStatus
    let client: BridgeClientStatus
    let permissions: BridgePermissions
    let logs: [String]
}

private struct BridgeConfig: Encodable {
    let allowTools: Bool
    let relayAddr: String
    let relayToken: String
    let token: String
    let clientName: String
    let forceRelay: Bool
    let clientAudio: Bool
    let swapCmdCtrl: Bool
    let hostPort: Int
    let hostName: String
    let hostFps: Int
    let hostBitrateKbps: Int
    let hostAudio: Bool
    let launchAtLogin: Bool?
}

private struct BridgePeer: Encodable {
    let deviceId: String
    let name: String
    let platform: String
    let lanAddrs: [String]
}

private struct BridgeSavedDevice: Encodable {
    let id: String
    let name: String
    let address: String
    let deviceId: String?
    let platform: String
    let token: String
    let profile: String
}

private struct BridgeHostStatus: Encodable {
    let toolConnections: UInt32
    let supported: Bool
    let running: Bool
    let deviceId: String
    let boundPort: Int
    let resolution: String
    let encodedFps: Double
    let connectedClients: Int
    let statusMessage: String
    let lastError: String?
    let localAddresses: [String]
}

private struct BridgeClientStatus: Encodable {
    var attempt = 0
    var stage: String?
    var errorKind: String?
    let connecting: Bool
    let connected: Bool
    let hostName: String
    let routeLabel: String
    let lastError: String?
}

private struct BridgePermissions: Encodable {
    let required: Bool
    let screenRecording: Bool
    let accessibility: Bool
}

private struct IncomingMessage: Decodable {
    let type: String
    let silent: Bool?
    let payload: IncomingPayload?
}

private struct IncomingPayload: Decodable {
    let allowTools: Bool?
    // connect
    let wallpaperKey: String?
    let deviceId: String?
    let directAddr: String?
    let token: String?
    let relayToken: String?
    let profile: String?
    let maxHeight: UInt32?
    let forceRelay: Bool?
    let name: String?

    // saveConfig
    let relayAddr: String?
    let clientName: String?
    let clientAudio: Bool?
    let swapCmdCtrl: Bool?
    let hostPort: Int?
    let hostName: String?
    let hostFps: Int?
    let hostBitrateKbps: Int?
    let hostAudio: Bool?
    let launchAtLogin: Bool?

    // addSavedDevice / removeSavedDevice
    let id: String?
    let platform: String?
    let address: String?

    // copyText / pickUpload
    let text: String?
    let notice: String?
    let kind: String?
}

// MARK: - Weak Script Message Proxy (prevents WKUserContentController retain cycle)

private final class WeakScriptMessageHandler: NSObject, WKScriptMessageHandler {
    weak var delegate: WKScriptMessageHandler?
    init(delegate: WKScriptMessageHandler) {
        self.delegate = delegate
    }
    func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
        delegate?.userContentController(userContentController, didReceive: message)
    }
}

// MARK: - Shared Coordinator

@MainActor
final class RcsWebUICoordinator: NSObject, WKScriptMessageHandler, WKNavigationDelegate {
    let client: RcsClientController
    let store: RcsAppStore
    #if os(macOS)
    let host: RcsHostController
    #endif

    weak var webView: WKWebView?
    private var isPageLoaded = false
    private var cancellables = Set<AnyCancellable>()
    private var refreshTimer: Timer?
    private let encoder = JSONEncoder()
    private let tools = DeviceTools()
    #if os(iOS)
    private let fileStaging = UploadStagingStore()
    private lazy var iosFiles = IOSFileTransferBridge(staging: fileStaging)
    private var isToolSessionOpen = false
    private var toolSessionGeneration = 0
    private var pendingBackgroundInterrupt = false
    #endif
    #if os(macOS)
    // Asking the system each time the state is sent would be slow.
    private var launchAtLogin: Bool? = SMAppService.mainApp.status == .enabled
    #else
    private let launchAtLogin: Bool? = nil
    #endif

    #if os(macOS)
    init(client: RcsClientController, store: RcsAppStore, host: RcsHostController) {
        self.client = client
        self.store = store
        self.host = host
        super.init()
        setupObservers()
    }
    #else
    init(client: RcsClientController, store: RcsAppStore) {
        self.client = client
        self.store = store
        super.init()
        setupObservers()
    }
    #endif

    deinit {
        refreshTimer?.invalidate()
        #if os(iOS)
        fileStaging.cleanupAllActive()
        #endif
    }

    private func setupObservers() {
        let stateSignal = PassthroughSubject<Void, Never>()

        client.objectWillChange.sink { _ in stateSignal.send(()) }.store(in: &cancellables)
        store.objectWillChange.sink { _ in stateSignal.send(()) }.store(in: &cancellables)
        #if os(macOS)
        host.objectWillChange.sink { _ in stateSignal.send(()) }.store(in: &cancellables)
        #endif

        stateSignal
            .debounce(for: .milliseconds(30), scheduler: RunLoop.main)
            .sink { [weak self] _ in
                self?.pushStateToWeb()
            }
            .store(in: &cancellables)

        // Initial startup sync
        client.swapCommandAndControl = store.swapCmdCtrl
        client.setAudioMuted(!store.clientAudio)
        #if os(macOS)
        tools.allowTools(enabled: store.allowTools)
        if !store.checkedAutoStart {
            store.checkedAutoStart = true
            if store.autoStartHost {
                // Present the guide after SwiftUI has attached the main window.
                DispatchQueue.main.async { [weak self] in
                    self?.prepareHost()
                }
            }
        }
        // Pick up permission changes when the user comes back from System Settings.
        NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)
            .sink { [weak self] _ in
                self?.host.refreshPermissions()
                self?.launchAtLogin = SMAppService.mainApp.status == .enabled
                self?.pushStateToWeb()
            }
            .store(in: &cancellables)
        #elseif os(iOS)
        fileStaging.cleanupStaleFiles()
        NotificationCenter.default.publisher(for: UIApplication.didEnterBackgroundNotification)
            .sink { [weak self] _ in
                self?.handleEnterBackground()
            }
            .store(in: &cancellables)
        NotificationCenter.default.publisher(for: UIApplication.didBecomeActiveNotification)
            .sink { [weak self] _ in
                self?.handleBecomeActive()
            }
            .store(in: &cancellables)
        #endif
        refreshPeers(silent: true)

        // Periodic 15s presence refresh
        refreshTimer = Timer.scheduledTimer(withTimeInterval: 15, repeats: true) { [weak self] _ in
            Task { @MainActor [weak self] in
                guard let self else { return }
                switch self.client.state {
                case .disconnected, .failed: self.refreshPeers(silent: true)
                case .connecting, .connected, .reconnecting: break
                }
            }
        }
    }

    func loadBundle(in webView: WKWebView) {
        self.webView = webView
        if let url = Bundle.main.url(forResource: "index", withExtension: "html") {
            webView.loadFileURL(url, allowingReadAccessTo: url.deletingLastPathComponent())
        } else {
            webView.loadHTMLString(
                "<html><body style='font-family:-apple-system;padding:32px'><h3>RCS Web UI 资源缺失</h3><p>请先运行 ui/npm run build 构建统一前端。</p></body></html>",
                baseURL: nil
            )
        }
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        isPageLoaded = true
        pushStateToWeb()
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        let url = action.request.url
        let local = url?.absoluteString == "about:blank" ||
            (url?.isFileURL == true && url == Bundle.main.url(forResource: "index", withExtension: "html"))
        decisionHandler(local ? .allow : .cancel)
    }

    func userContentController(
        _ userContentController: WKUserContentController,
        didReceive message: WKScriptMessage
    ) {
        guard message.frameInfo.isMainFrame, let raw = message.body as? String,
              let data = raw.data(using: .utf8),
              let action = try? JSONDecoder().decode(IncomingMessage.self, from: data)
        else {
            return
        }
        handle(action)
    }

    private func handle(_ action: IncomingMessage) {
        let p = action.payload
        switch action.type {
        case "getWallpaper":
            guard let key = p?.id, let url = WallpaperCache.url(for: key),
                  let data = try? Data(contentsOf: url),
                  let args = try? JSONEncoder().encode([key, data.base64EncodedString()]),
                  let json = String(data: args, encoding: .utf8) else { return }
            webView?.evaluateJavaScript("window.__rcsOnWallpaper?.(...\(json))")

        case "tools":
            guard let raw = p?.text else { return }
            #if os(iOS)
            let rewritten = fileStaging.rewriteOutgoingCommand(raw)
            if rewritten.op == "open" {
                isToolSessionOpen = true
                toolSessionGeneration &+= 1
                pendingBackgroundInterrupt = false
            } else if rewritten.op == "close" {
                isToolSessionOpen = false
                toolSessionGeneration &+= 1
                pendingBackgroundInterrupt = false
            }
            if let failedId = rewritten.failedTransferId, let failedError = rewritten.failedError {
                let synthetic: [[String: Any]] = [
                    ["type": "end", "id": failedId, "data": NSNull(), "error": failedError]
                ]
                if let data = try? JSONSerialization.data(withJSONObject: synthetic),
                   let json = String(data: data, encoding: .utf8)
                {
                    webView?.evaluateJavaScript("window.__rcsTools?.(\(json))")
                }
                return
            }
            let reply = tools.dispatch(raw: rewritten.rewritten)
            if !reply.isEmpty {
                fileStaging.observeToolEvents(reply)
                webView?.evaluateJavaScript("window.__rcsTools?.(\(reply))")
            }
            #else
            let reply = tools.dispatch(raw: raw)
            if !reply.isEmpty {
                webView?.evaluateJavaScript("window.__rcsTools?.(\(reply))")
            }
            #endif

        case "pickUpload":
            #if os(iOS)
            let kind = p?.kind ?? "files"
            let gen = toolSessionGeneration
            let completion: ([StagedUpload], [String]) -> Void = { [weak self] items, errors in
                guard let self else { return }
                if !self.isToolSessionOpen || gen != self.toolSessionGeneration {
                    self.fileStaging.discardStaged(items.map(\.stagingId))
                    return
                }
                self.pushMobileFilesEvent(MobileFilesPickedEvent(items: items, errors: errors))
            }
            if kind == "photos" {
                iosFiles.pickPhotos(from: webView, completion: completion)
            } else {
                iosFiles.pickFiles(from: webView, completion: completion)
            }
            #endif

        case "shareDownloadedFile":
            #if os(iOS)
            guard let name = p?.name, let url = fileStaging.downloadedFileURL(name: name) else {
                pushToast("找不到已下载的文件")
                return
            }
            if !iosFiles.shareFile(url: url, from: webView) {
                pushToast("文件已保存到「文件」App 的 RCS 文件夹")
            }
            #endif

        case "discardUpload":
            #if os(iOS)
            if let id = p?.id {
                fileStaging.discardStaged([id])
            }
            #endif

        case "getState":
            pushStateToWeb()

        case "refreshPeers":
            refreshPeers(silent: action.silent ?? false)

        case "toggleHost":
            #if os(macOS)
            toggleHost()
            #endif

        case "connect":
            let trimmedDevId = p?.deviceId?.trimmingCharacters(in: .whitespacesAndNewlines)
            let trimmedAddr = p?.directAddr?.trimmingCharacters(in: .whitespacesAndNewlines)

            #if os(macOS)
            if isSelfTarget(deviceId: trimmedDevId, directAddr: trimmedAddr) {
                store.logWarn("已阻止远程连接本机（防止无限镜像）")
                pushToast("不能远程控制本机（会造成无限镜像）")
                return
            }
            #endif

            let profile = parseProfile(p?.profile)
            let devToken = (p?.token?.isEmpty == false) ? p!.token! : store.token
            let useForceRelay = p?.forceRelay ?? store.forceRelay
            // Cmd/Ctrl swapping is only for Windows hosts; a Mac needs Cmd to stay Cmd.
            let target = p?.deviceId?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            let address = p?.directAddr?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            let platform = client.onlinePeers.first {
                (!target.isEmpty && $0.deviceId == target) || (!address.isEmpty && $0.lanAddrs.contains(address))
            }?.platform ?? store.savedDevices.first {
                (!target.isEmpty && $0.deviceId == target) || (!address.isEmpty && $0.address == address)
            }?.platform
            client.swapCommandAndControl = store.swapCmdCtrl && platform?.lowercased() != "macos"
            client.hostIsMac = platform?.lowercased() == "macos"
            client.setAudioMuted(!store.clientAudio)

            if let devId = trimmedDevId, !devId.isEmpty {
                let relay = store.relayAddr.trimmingCharacters(in: .whitespacesAndNewlines)
                if !relay.isEmpty {
                    store.logInfo("发起公网连接: \(p?.name ?? devId) (\(devId)) [\(profile.zhLabel)]")
                    client.connectViaRelay(
                        relayAddr: relay,
                        relayToken: store.relayToken,
                        deviceId: devId,
                        token: devToken,
                        clientName: store.resolvedClientName,
                        profile: profile,
                        maxHeight: p?.maxHeight ?? 0,
                        forceRelay: useForceRelay,
                        wallpaperKey: p?.wallpaperKey
                    )
                    return
                }
            }
            if let addr = trimmedAddr, !addr.isEmpty {
                store.logInfo("发起 IP 直连: \(p?.name ?? addr) (\(addr)) [\(profile.zhLabel)]")
                client.connect(
                    serverAddr: addr,
                    token: devToken,
                    clientName: store.resolvedClientName,
                    profile: profile,
                    maxHeight: p?.maxHeight ?? 0,
                    wallpaperKey: p?.wallpaperKey
                )
            } else {
                store.logError("缺少公网服务器或直连地址")
                pushToast("请先在「设置」中填写公网服务器地址")
            }

        case "cancelConnect":
            client.disconnect()

        case "saveConfig":
            guard let p else { return }
            #if os(macOS)
            if let enabled = p.allowTools {
                store.allowTools = enabled
                tools.allowTools(enabled: enabled)
            }
            #endif
            if let v = p.relayAddr { store.relayAddr = v }
            if let v = p.token { store.token = v }
            if let v = p.relayToken { store.relayToken = v }
            if let v = p.clientName { store.clientName = v }
            if let v = p.forceRelay { store.forceRelay = v }
            if let v = p.clientAudio {
                store.clientAudio = v
                client.setAudioMuted(!v)
            }
            if let v = p.swapCmdCtrl {
                store.swapCmdCtrl = v
                client.swapCommandAndControl = v
            }
            if let v = p.hostPort { store.hostPort = v }
            if let v = p.hostName { store.hostName = v }
            if let v = p.hostFps { store.hostFps = v }
            if let v = p.hostBitrateKbps { store.hostBitrateKbps = v }
            if let v = p.hostAudio { store.hostAudio = v }
            #if os(macOS)
            if let v = p.launchAtLogin { setLaunchAtLogin(v) }
            #endif
            #if os(iOS)
            if p.relayAddr != nil || p.relayToken != nil {
                client.forgetPeers()
                refreshPeers(silent: true)
            }
            #endif
            pushStateToWeb()

        case "addSavedDevice":
            guard let p else { return }
            let saved = store.addSavedDevice(
                name: p.name ?? "",
                platform: p.platform ?? "windows",
                deviceId: p.deviceId ?? "",
                directAddr: p.address ?? "",
                token: p.token ?? store.token,
                profile: parseProfile(p.profile)
            )
            pushToast("已添加设备: \(saved.name)")
            pushStateToWeb()

        case "updateSavedDevice":
            if let p, let id = p.id.flatMap(UUID.init(uuidString:)) {
                store.updateSavedDevice(
                    id: id,
                    name: p.name ?? "",
                    platform: p.platform ?? "windows",
                    deviceId: p.deviceId ?? "",
                    directAddr: p.address ?? "",
                    token: p.token ?? ""
                )
                pushStateToWeb()
            }

        case "removeSavedDevice":
            if let idStr = p?.id, let uuid = UUID(uuidString: idStr) {
                store.removeSavedDevice(id: uuid)
                pushStateToWeb()
            }

        case "copyText":
            if let text = p?.text {
                #if os(macOS)
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(text, forType: .string)
                #elseif os(iOS)
                UIPasteboard.general.string = text
                #endif
            }

        case "clearLogs":
            store.clearLogs()
            pushStateToWeb()

        case "refreshPermissions":
            #if os(macOS)
            host.refreshPermissions()
            pushStateToWeb()
            #endif

        case "requestPermissions":
            #if os(macOS)
            host.refreshPermissions()
            store.permissionGuide = HostPermissionRequest()
            #endif

        default:
            break
        }
    }

    private func parseProfile(_ raw: String?) -> RcsProfileChoice {
        switch raw?.lowercased() {
        case "office": return .office
        case "gaming": return .gaming
        default: return .balanced
        }
    }

    private func profileWireString(_ choice: RcsProfileChoice) -> String {
        switch choice {
        case .office: return "office"
        case .balanced: return "balanced"
        case .gaming: return "gaming"
        }
    }

    private func refreshPeers(silent: Bool) {
        let relay = store.relayAddr.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !relay.isEmpty else { return }
        client.refreshOnlinePeers(relayAddr: relay, token: store.relayToken)
        if !silent {
            store.logInfo("手动刷新公网在线设备: \(relay)")
        }
    }

    #if os(macOS)
    private func setLaunchAtLogin(_ enabled: Bool) {
        let service = SMAppService.mainApp
        do {
            if enabled { try service.register() } else { try service.unregister() }
        } catch {
            store.logInfo("修改登录启动失败: \(error.localizedDescription)")
        }
        launchAtLogin = service.status == .enabled
        if enabled, service.status == .requiresApproval {
            pushToast("请到系统设置 → 通用 → 登录项，允许 RCS")
        } else if launchAtLogin != enabled {
            pushToast("没能修改开机启动")
        }
    }

    private func prepareHost() {
        guard !host.isRunning else { return }
        host.refreshPermissions()
        guard host.hasScreenRecordingPermission && host.hasAccessibilityPermission else {
            // After a start at login the window is hidden, and the guide with it.
            MainWindow.show()
            store.permissionGuide = HostPermissionRequest(start: { [weak self] in
                self?.startHost()
            })
            return
        }
        startHost()
    }

    private func startHost() {
        guard !host.isRunning else { return }
        host.refreshPermissions()
        guard host.hasScreenRecordingPermission else {
            pushToast("请先允许 RCS 录制屏幕")
            return
        }
        let relay = store.relayAddr.trimmingCharacters(in: .whitespacesAndNewlines)
        let bind = "0.0.0.0:\(store.hostPort)"
        store.logInfo("开启本机被控: \(bind) | 设备号: \(host.deviceId)")
        // The switch comes back the way it was left.
        store.autoStartHost = true
        host.startHost(
            bindAddr: bind,
            token: store.token,
            hostName: store.hostName,
            fps: store.hostFps,
            bitrateKbps: store.hostBitrateKbps,
            captureAudio: store.hostAudio,
            relayAddr: relay.isEmpty ? nil : relay,
            relayToken: store.relayToken
        )
        pushToast("正在开启本机被控…")
        refreshAfterHostChange()
    }

    private func toggleHost() {
        if host.isRunning {
            host.stopHost()
            store.autoStartHost = false
            store.logInfo("已停止本机被控")
            pushToast("已停止本机被控")
            refreshAfterHostChange()
        } else {
            prepareHost()
        }
    }

    private func refreshAfterHostChange() {
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.0) { [weak self] in
            self?.refreshPeers(silent: true)
        }
    }
    #endif

    private func buildPayload() -> BridgeStatePayload {
        #if os(macOS)
        let platformStr = "macos"
        let recentKeys = WallpaperCache.recentKeys
        let hostPayload = BridgeHostStatus(
            toolConnections: tools.toolConnections(),
            supported: true,
            running: host.isRunning,
            deviceId: host.deviceId,
            boundPort: host.boundPort == 0 ? store.hostPort : Int(host.boundPort),
            resolution: host.captureResolution,
            encodedFps: host.encodedFps,
            connectedClients: host.connectedClients.count,
            statusMessage: host.statusMessage,
            lastError: host.errorMessage,
            localAddresses: host.localAddresses.map { "\($0):\(store.hostPort)" }
        )
        let permPayload = BridgePermissions(
            required: true,
            screenRecording: host.hasScreenRecordingPermission,
            accessibility: host.hasAccessibilityPermission
        )
        #else
        let platformStr = "ios"
        let recentKeys = WallpaperCache.recentKeys
        let hostPayload = BridgeHostStatus(
            toolConnections: 0,
            supported: false,
            running: false,
            deviceId: "",
            boundPort: 29500,
            resolution: "-",
            encodedFps: 0,
            connectedClients: 0,
            statusMessage: "",
            lastError: nil,
            localAddresses: []
        )
        let permPayload = BridgePermissions(
            required: false,
            screenRecording: true,
            accessibility: true
        )
        #endif

        var clientStatus: BridgeClientStatus = {
            switch client.state {
            case .disconnected:
                return BridgeClientStatus(connecting: false, connected: false, hostName: "", routeLabel: "", lastError: nil)
            case .connecting:
                return BridgeClientStatus(connecting: true, connected: false, hostName: "", routeLabel: "", lastError: nil)
            case let .connected(info), let .reconnecting(info):
                return BridgeClientStatus(
                    connecting: false,
                    connected: true,
                    hostName: info.hostName,
                    routeLabel: (client.activeRoute ?? info.route).displayName,
                    lastError: nil
                )
            case let .failed(failure):
                return BridgeClientStatus(
                    errorKind: failure.kind.rawValue, connecting: false, connected: false,
                    hostName: "", routeLabel: "", lastError: failure.message
                )
            }
        }()
        clientStatus.attempt = client.attempt
        clientStatus.stage = client.connectStage.map {
            switch $0 {
            case .findingDevice: return "finding"
            case .direct: return "direct"
            case .relay: return "relay"
            case .handshake: return "handshake"
            }
        }

        return BridgeStatePayload(
            recentKeys: recentKeys,
            recentTimes: WallpaperCache.recentTimes,
            hasPeerList: client.hasPeerList,
            platform: platformStr,
            config: BridgeConfig(
                allowTools: store.allowTools,
                relayAddr: store.relayAddr,
                relayToken: store.relayToken,
                token: store.token,
                clientName: store.clientName,
                forceRelay: store.forceRelay,
                clientAudio: store.clientAudio,
                swapCmdCtrl: store.swapCmdCtrl,
                hostPort: store.hostPort,
                hostName: store.hostName,
                hostFps: store.hostFps,
                hostBitrateKbps: store.hostBitrateKbps,
                hostAudio: store.hostAudio,
                launchAtLogin: launchAtLogin
            ),
            onlinePeers: client.onlinePeers.map {
                BridgePeer(deviceId: $0.deviceId, name: $0.name, platform: $0.platform, lanAddrs: $0.lanAddrs)
            },
            savedDevices: store.savedDevices.map {
                BridgeSavedDevice(
                    id: $0.id.uuidString,
                    name: $0.name,
                    address: $0.address,
                    deviceId: $0.deviceId,
                    platform: $0.platform,
                    token: $0.token,
                    profile: profileWireString($0.profile)
                )
            },
            isRefreshing: client.isRefreshingPeers,
            discoveryError: client.peerDiscoveryError,
            host: hostPayload,
            client: clientStatus,
            permissions: permPayload,
            logs: store.logs
        )
    }

    func pushStateToWeb() {
        guard isPageLoaded, let webView else { return }
        let payload = buildPayload()
        guard let data = try? encoder.encode(payload),
              let json = String(data: data, encoding: .utf8)
        else { return }
        webView.evaluateJavaScript("window.__rcsOnState && window.__rcsOnState(\(json));")
    }

    func pushToast(_ message: String) {
        guard isPageLoaded, let webView else { return }
        guard let data = try? encoder.encode(message),
              let quoted = String(data: data, encoding: .utf8)
        else { return }
        webView.evaluateJavaScript("window.__rcsOnToast && window.__rcsOnToast(\(quoted));")
    }

    #if os(iOS)
    private struct MobileFilesPickedEvent: Encodable {
        let type = "picked"
        let items: [StagedUpload]
        let errors: [String]
    }

    private struct MobileFilesInterruptedEvent: Encodable {
        let type = "interrupted"
        let reason: String
    }

    private func pushMobileFilesEvent<T: Encodable>(_ event: T) {
        guard isPageLoaded, let webView,
              let data = try? encoder.encode(event),
              let json = String(data: data, encoding: .utf8)
        else { return }
        webView.evaluateJavaScript("window.__rcsMobileFiles?.(\(json))")
    }

    private func handleEnterBackground() {
        guard isToolSessionOpen else { return }
        let interrupted = fileStaging.interruptActiveTransfers()
        if !interrupted.isEmpty {
            // Closing the workspace aborts QUIC streams and cleans up partial files on both ends.
            _ = tools.dispatch(raw: #"{"op":"close"}"#)
            isToolSessionOpen = false
            toolSessionGeneration &+= 1
            pendingBackgroundInterrupt = true
            pushMobileFilesEvent(MobileFilesInterruptedEvent(reason: "离开应用后传输已中断，请重新连接后再传"))
        }
    }

    private func handleBecomeActive() {
        if pendingBackgroundInterrupt {
            pendingBackgroundInterrupt = false
            pushMobileFilesEvent(MobileFilesInterruptedEvent(reason: "离开应用后传输已中断，请重新连接后再传"))
        }
    }
    #endif

    #if os(macOS)
    private func isSelfTarget(deviceId: String?, directAddr: String?) -> Bool {
        let myId = host.deviceId.trimmingCharacters(in: .whitespacesAndNewlines)
        if let targetId = deviceId, !targetId.isEmpty, !myId.isEmpty,
           targetId.caseInsensitiveCompare(myId) == .orderedSame
        {
            return true
        }
        guard let rawAddr = directAddr, !rawAddr.isEmpty else { return false }
        let lower = rawAddr.lowercased()
        let hostPart: String
        var portPart: UInt16?
        if lower.hasPrefix("["), let endIdx = lower.firstIndex(of: "]") {
            hostPart = String(lower[lower.index(after: lower.startIndex)..<endIdx])
            let after = lower[lower.index(after: endIdx)...]
            if after.hasPrefix(":") {
                portPart = UInt16(after.dropFirst())
            }
        } else if let colonIdx = lower.lastIndex(of: ":") {
            hostPart = String(lower[..<colonIdx])
            portPart = UInt16(lower[lower.index(after: colonIdx)...])
        } else {
            hostPart = lower
        }
        if hostPart == "127.0.0.1" || hostPart == "localhost" || hostPart == "::1" || hostPart == "0.0.0.0" {
            return true
        }
        let myPort: UInt16 = host.boundPort != 0 ? host.boundPort : UInt16(store.hostPort)
        let localIps = host.localAddresses.compactMap { entry -> String? in
            if let colon = entry.lastIndex(of: ":") {
                return entry[entry.index(after: colon)...].trimmingCharacters(in: .whitespacesAndNewlines)
            }
            return entry.trimmingCharacters(in: .whitespacesAndNewlines)
        }
        if localIps.contains(where: { $0.caseInsensitiveCompare(hostPart) == .orderedSame }) {
            if portPart == nil || portPart == myPort {
                return true
            }
        }
        return false
    }
    #endif
}

// MARK: - SwiftUI WebView Host (macOS + iOS)

#if os(macOS)
struct RcsWebUIView: NSViewRepresentable {
    @ObservedObject var client: RcsClientController
    @ObservedObject var store: RcsAppStore
    @ObservedObject var host: RcsHostController

    func makeCoordinator() -> RcsWebUICoordinator {
        RcsWebUICoordinator(client: client, store: store, host: host)
    }

    func makeNSView(context: Context) -> WKWebView {
        let config = WKWebViewConfiguration()
        config.userContentController.add(WeakScriptMessageHandler(delegate: context.coordinator), name: "rcs")
        let webView = WKWebView(frame: .zero, configuration: config)
        webView.navigationDelegate = context.coordinator
        webView.allowsBackForwardNavigationGestures = false
        webView.setValue(false, forKey: "drawsBackground")
        context.coordinator.loadBundle(in: webView)
        return webView
    }

    func updateNSView(_ nsView: WKWebView, context: Context) {
        // State pushed reactively via Combine coordinator
    }
}
#elseif os(iOS)
struct RcsWebUIView: UIViewRepresentable {
    @ObservedObject var client: RcsClientController
    @ObservedObject var store: RcsAppStore

    func makeCoordinator() -> RcsWebUICoordinator {
        RcsWebUICoordinator(client: client, store: store)
    }

    func makeUIView(context: Context) -> WKWebView {
        let config = WKWebViewConfiguration()
        config.userContentController.add(WeakScriptMessageHandler(delegate: context.coordinator), name: "rcs")
        let webView = WKWebView(frame: .zero, configuration: config)
        webView.navigationDelegate = context.coordinator
        webView.allowsBackForwardNavigationGestures = false
        webView.isOpaque = true
        // Same as --surface in mobile.css.
        let shellColor = UIColor { $0.userInterfaceStyle == .dark
            ? .black : UIColor(red: 242 / 255, green: 243 / 255, blue: 247 / 255, alpha: 1) }
        webView.backgroundColor = shellColor
        webView.scrollView.backgroundColor = shellColor
        webView.scrollView.isScrollEnabled = false
        webView.scrollView.bounces = false
        webView.scrollView.contentInsetAdjustmentBehavior = .never
        context.coordinator.loadBundle(in: webView)
        return webView
    }

    func updateUIView(_ uiView: WKWebView, context: Context) {
        // State pushed reactively via Combine coordinator
    }
}
#endif
