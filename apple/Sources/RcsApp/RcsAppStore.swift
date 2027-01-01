import Foundation
import RcsAppleCore
import SwiftUI

struct SavedDevice: Codable, Identifiable, Equatable {
    var id: UUID = UUID()
    var name: String
    var address: String
    var deviceId: String?
    var platform: String
    var token: String
    var profileRaw: String

    var profile: RcsProfileChoice {
        get { RcsProfileChoice(rawValue: profileRaw) ?? .balanced }
        set { profileRaw = newValue.rawValue }
    }
}

extension RcsProfileChoice {
    var zhLabel: String {
        switch self {
        case .office: return "办公清晰"
        case .balanced: return "均衡"
        case .gaming: return "游戏高刷"
        }
    }
}

@MainActor
final class RcsAppStore: ObservableObject {
    private static let savedDevicesKey = "rcs.savedDevices.v1"

    // Network & shared settings (kept compatible with existing UserDefaults keys)
    @Published var relayAddr: String {
        didSet { UserDefaults.standard.set(relayAddr, forKey: "rcs.relayAddr") }
    }
    @Published var relayToken: String {
        didSet { UserDefaults.standard.set(relayToken, forKey: "rcs.relayToken") }
    }
    @Published var token: String {
        didSet {
            UserDefaults.standard.set(token, forKey: "rcs.token")
            UserDefaults.standard.set(token, forKey: "rcs.host.token")
        }
    }
    @Published var clientName: String {
        didSet { UserDefaults.standard.set(clientName, forKey: "rcs.clientName") }
    }
    @Published var swapCmdCtrl: Bool {
        didSet { UserDefaults.standard.set(swapCmdCtrl, forKey: "rcs.swapCmdCtrl") }
    }
    @Published var allowTools: Bool { didSet { UserDefaults.standard.set(allowTools, forKey: "rcs.host.allowTools") } }
    @Published var forceRelay: Bool {
        didSet { UserDefaults.standard.set(forceRelay, forKey: "rcs.forceRelay") }
    }
    @Published var clientAudio: Bool {
        didSet { UserDefaults.standard.set(clientAudio, forKey: "rcs.clientAudio") }
    }

    // macOS Host settings
    #if os(macOS)
    @Published var permissionGuide: HostPermissionRequest?
    var checkedAutoStart = false
    #endif

    @Published var hostPort: Int {
        didSet { UserDefaults.standard.set(hostPort, forKey: "rcs.host.port") }
    }
    @Published var hostName: String {
        didSet { UserDefaults.standard.set(hostName, forKey: "rcs.host.name") }
    }
    @Published var hostFps: Int {
        didSet { UserDefaults.standard.set(hostFps, forKey: "rcs.host.fps") }
    }
    @Published var hostBitrateKbps: Int {
        didSet { UserDefaults.standard.set(hostBitrateKbps, forKey: "rcs.host.bitrateKbps") }
    }
    @Published var hostAudio: Bool {
        didSet { UserDefaults.standard.set(hostAudio, forKey: "rcs.host.captureAudio") }
    }
    @Published var autoStartHost: Bool {
        didSet { UserDefaults.standard.set(autoStartHost, forKey: "rcs.host.autoStart") }
    }

    @Published var savedDevices: [SavedDevice] = [] {
        didSet { persistSavedDevices() }
    }

    @Published private(set) var logs: [String] = []

    private let timeFormatter: DateFormatter = {
        let f = DateFormatter()
        f.dateFormat = "HH:mm:ss"
        return f
    }()

    init() {
        let d = UserDefaults.standard
        let storedRelay = d.string(forKey: "rcs.relayAddr") ?? "1.13.141.84:29600"
        let storedToken = d.string(forKey: "rcs.token") ?? d.string(forKey: "rcs.host.token") ?? "dev-secret"
        let storedClientName = d.string(forKey: "rcs.clientName") ?? RcsClientController.defaultClientName()
        let storedSwap = d.object(forKey: "rcs.swapCmdCtrl") as? Bool ?? true
        let storedForceRelay = d.object(forKey: "rcs.forceRelay") as? Bool ?? false
        let storedClientAudio = d.object(forKey: "rcs.clientAudio") as? Bool ?? true

        let storedHostPort = d.object(forKey: "rcs.host.port") as? Int ?? 29500
        #if os(macOS)
        let defaultHostName = Host.current().localizedName ?? "macOS Host"
        #else
        let defaultHostName = RcsClientController.defaultClientName()
        #endif
        let storedHostName = d.string(forKey: "rcs.host.name") ?? defaultHostName
        let storedHostFps = d.object(forKey: "rcs.host.fps") as? Int ?? 60
        let storedHostBitrate = d.object(forKey: "rcs.host.bitrateKbps") as? Int ?? 20_000
        let storedHostAudio = d.object(forKey: "rcs.host.captureAudio") as? Bool ?? true
        let storedAutoStart = d.object(forKey: "rcs.host.autoStart") as? Bool ?? false

        self.relayAddr = storedRelay
        self.token = storedToken
        // Earlier versions had one password for the relay and the devices.
        let firstRun = d.string(forKey: "rcs.relayToken") == nil
        self.relayToken = d.string(forKey: "rcs.relayToken") ?? storedToken
        if firstRun { d.set(storedToken, forKey: "rcs.relayToken") }
        self.clientName = storedClientName
        self.swapCmdCtrl = storedSwap
        self.forceRelay = storedForceRelay
        self.clientAudio = storedClientAudio
        self.hostPort = storedHostPort
        self.hostName = storedHostName
        self.hostFps = storedHostFps
        self.hostBitrateKbps = storedHostBitrate
        self.hostAudio = storedHostAudio
        self.autoStartHost = storedAutoStart
        self.allowTools = d.object(forKey: "rcs.host.allowTools") as? Bool ?? true

        if let data = d.data(forKey: Self.savedDevicesKey),
           let decoded = try? JSONDecoder().decode([SavedDevice].self, from: data)
        {
            self.savedDevices = decoded
        }
        if firstRun {
            // Devices saved with the shared password follow it when it changes.
            for i in savedDevices.indices { savedDevices[i].token = ownToken(savedDevices[i].token) }
            persistSavedDevices()
        }

        logInfo("RCS 远程启动完成 | 公网服: \(storedRelay.isEmpty ? "未配置" : storedRelay)")
    }

    var resolvedClientName: String {
        let trimmed = clientName.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? RcsClientController.defaultClientName() : trimmed
    }

    func logInfo(_ msg: String) { appendLog("INFO", msg) }
    func logWarn(_ msg: String) { appendLog("WARN", msg) }
    func logError(_ msg: String) { appendLog("ERROR", msg) }

    func clearLogs() {
        logs.removeAll()
    }

    private func appendLog(_ level: String, _ msg: String) {
        let stamp = timeFormatter.string(from: Date())
        logs.append("[\(stamp)] [\(level)] \(msg)")
        if logs.count > 500 {
            logs.removeFirst(logs.count - 500)
        }
    }

    func addSavedDevice(
        name: String,
        platform: String,
        deviceId: String,
        directAddr: String,
        token: String,
        profile: RcsProfileChoice
    ) -> SavedDevice {
        let cleanId = deviceId.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanAddr = directAddr.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let finalName = cleanName.isEmpty ? (!cleanId.isEmpty ? cleanId : cleanAddr) : cleanName

        let dev = SavedDevice(
            name: finalName,
            address: cleanAddr,
            deviceId: cleanId.isEmpty ? nil : cleanId,
            platform: platform,
            token: ownToken(token),
            profileRaw: profile.rawValue
        )
        savedDevices.append(dev)
        logInfo("已保存设备: \(finalName)")
        return dev
    }

    func updateSavedDevice(id: UUID, name: String, platform: String, deviceId: String, directAddr: String, token: String) {
        guard let idx = savedDevices.firstIndex(where: { $0.id == id }) else { return }
        let cleanId = deviceId.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        var dev = savedDevices[idx]
        if !cleanName.isEmpty { dev.name = cleanName }
        dev.platform = platform
        dev.deviceId = cleanId.isEmpty ? nil : cleanId
        dev.address = directAddr.trimmingCharacters(in: .whitespacesAndNewlines)
        dev.token = ownToken(token)
        savedDevices[idx] = dev
        logInfo("已修改设备: \(dev.name)")
    }

    /// Devices that use the shared password keep following it when it changes.
    private func ownToken(_ token: String) -> String {
        token == self.token ? "" : token
    }

    func removeSavedDevice(id: UUID) {
        if let idx = savedDevices.firstIndex(where: { $0.id == id }) {
            let removed = savedDevices.remove(at: idx)
            logInfo("已移除收藏设备: \(removed.name)")
        }
    }

    private func persistSavedDevices() {
        if let data = try? JSONEncoder().encode(savedDevices) {
            UserDefaults.standard.set(data, forKey: Self.savedDevicesKey)
        }
    }
}
