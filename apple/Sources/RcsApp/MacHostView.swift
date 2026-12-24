#if os(macOS)
import AppKit
import RcsAppleCore
import SwiftUI

struct MacHostView: View {
    @ObservedObject var host: RcsHostController

    @AppStorage("rcs.relayAddr") private var relayAddr: String = "1.13.141.84:29600"
    @AppStorage("rcs.host.bindAddr") private var bindAddr: String = "0.0.0.0:29500"
    @AppStorage("rcs.host.token") private var token: String = "dev-secret"
    @AppStorage("rcs.host.name") private var hostName: String = Host.current().localizedName ?? "macOS Host"
    @AppStorage("rcs.host.fps") private var fps: Int = 60
    @AppStorage("rcs.host.bitrateKbps") private var bitrateKbps: Int = 12_000
    @AppStorage("rcs.host.captureAudio") private var captureAudio: Bool = true

    @State private var copiedDeviceId: Bool = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                HStack(spacing: 14) {
                    Image(systemName: host.isRunning ? "antenna.radiowaves.left.and.right.circle.fill" : "desktopcomputer")
                        .font(.system(size: 38))
                        .foregroundStyle(host.isRunning ? .green : .secondary)
                    VStack(alignment: .leading, spacing: 4) {
                        Text("macOS Host Mode")
                            .font(.title2.bold())
                        Text("ScreenCaptureKit desktop & audio + VideoToolbox H.264 hardware encoder + CGEvent input.")
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                    }
                }

                deviceIdentityCard
                permissionsCard
                configCard
                statusCard
            }
            .frame(maxWidth: 680)
            .padding(24)
            .frame(maxWidth: .infinity)
        }
    }

    private var deviceIdentityCard: some View {
        HStack(spacing: 16) {
            VStack(alignment: .leading, spacing: 4) {
                Text("This Mac's Device ID")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                Text(host.deviceId)
                    .font(.system(size: 26, weight: .bold, design: .monospaced))
                    .textSelection(.enabled)
                Text("Share this 9-digit ID when connecting via a Public Relay Server (no Tailscale required).")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            Spacer()

            Button {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(host.deviceId, forType: .string)
                copiedDeviceId = true
                DispatchQueue.main.asyncAfter(deadline: .now() + 2.0) {
                    copiedDeviceId = false
                }
            } label: {
                Label(
                    copiedDeviceId ? "Copied" : "Copy ID",
                    systemImage: copiedDeviceId ? "checkmark" : "doc.on.doc"
                )
            }
            .buttonStyle(.borderedProminent)
            .tint(copiedDeviceId ? .green : .accentColor)
        }
        .padding(16)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
    }

    private var permissionsCard: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("macOS Permissions")
                    .font(.headline)
                Spacer()
                Button("Refresh") {
                    host.refreshPermissions()
                }
                .controlSize(.small)
                Button("Request") {
                    host.requestPermissions()
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
            }

            HStack(spacing: 16) {
                permissionBadge(
                    title: "Screen Recording",
                    granted: host.hasScreenRecordingPermission
                )
                permissionBadge(
                    title: "Accessibility (CGEvent)",
                    granted: host.hasAccessibilityPermission
                )
            }
        }
        .padding(16)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
    }

    private func permissionBadge(title: String, granted: Bool) -> some View {
        Label(title, systemImage: granted ? "checkmark.circle.fill" : "exclamationmark.triangle.fill")
            .font(.subheadline)
            .foregroundStyle(granted ? .green : .orange)
    }

    private var configCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Host Configuration")
                .font(.headline)

            Grid(alignment: .leading, horizontalSpacing: 16, verticalSpacing: 10) {
                GridRow {
                    Text("Relay Server")
                        .foregroundStyle(.secondary)
                    VStack(alignment: .leading, spacing: 3) {
                        TextField("1.13.141.84:29600 (optional)", text: $relayAddr)
                            .textFieldStyle(.roundedBorder)
                            .disabled(host.isRunning)
                        Text("Automatically registers this Mac online for P2P / encrypted relay discovery.")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    }
                }
                GridRow {
                    Text("Bind Address")
                        .foregroundStyle(.secondary)
                    TextField("0.0.0.0:29500", text: $bindAddr)
                        .textFieldStyle(.roundedBorder)
                        .disabled(host.isRunning)
                }
                GridRow {
                    Text("Access Token")
                        .foregroundStyle(.secondary)
                    TextField("dev-secret", text: $token)
                        .textFieldStyle(.roundedBorder)
                        .disabled(host.isRunning)
                }
                GridRow {
                    Text("Host Name")
                        .foregroundStyle(.secondary)
                    TextField("macOS Host", text: $hostName)
                        .textFieldStyle(.roundedBorder)
                        .disabled(host.isRunning)
                }
                GridRow {
                    Text("Target FPS")
                        .foregroundStyle(.secondary)
                    Picker("FPS", selection: $fps) {
                        Text("30 fps").tag(30)
                        Text("60 fps").tag(60)
                        Text("120 fps").tag(120)
                    }
                    .pickerStyle(.segmented)
                    .disabled(host.isRunning)
                }
                GridRow {
                    Text("Video Bitrate")
                        .foregroundStyle(.secondary)
                    Picker("Bitrate", selection: $bitrateKbps) {
                        Text("8 Mbps").tag(8_000)
                        Text("12 Mbps").tag(12_000)
                        Text("20 Mbps").tag(20_000)
                        Text("35 Mbps").tag(35_000)
                    }
                    .pickerStyle(.segmented)
                    .disabled(host.isRunning)
                }
            }

            Toggle("Capture System Audio (48kHz stereo PCM)", isOn: $captureAudio)
                .disabled(host.isRunning)

            HStack {
                if host.isRunning {
                    Button(role: .destructive) {
                        host.stopHost()
                    } label: {
                        Label("Stop Host", systemImage: "stop.fill")
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(.red)

                    Button {
                        host.broadcastLocalClipboard()
                    } label: {
                        Label("Push Clipboard", systemImage: "doc.on.clipboard")
                    }
                    .buttonStyle(.bordered)
                } else {
                    Button {
                        host.startHost(
                            bindAddr: bindAddr,
                            token: token,
                            hostName: hostName,
                            fps: fps,
                            bitrateKbps: bitrateKbps,
                            captureAudio: captureAudio,
                            relayAddr: relayAddr
                        )
                    } label: {
                        Label("Start Hosting", systemImage: "play.fill")
                    }
                    .buttonStyle(.borderedProminent)
                }
            }

            if let error = host.errorMessage {
                Label(error, systemImage: "xmark.octagon.fill")
                    .font(.callout)
                    .foregroundStyle(.red)
            }
        }
        .padding(16)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
    }

    private var statusCard: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Live Status")
                    .font(.headline)
                Spacer()
                Text(host.statusMessage)
                    .font(.caption.monospaced())
                    .foregroundStyle(host.isRunning ? .green : .secondary)
            }

            if host.isRunning {
                HStack(spacing: 24) {
                    statItem("Port", "\(host.boundPort)")
                    statItem("Resolution", host.captureResolution)
                    statItem("Encode FPS", String(format: "%.1f", host.encodedFps))
                    statItem("Clients", "\(host.connectedClients.count)")
                    if let activeRelay = host.activeRelayAddr {
                        statItem("Relay", activeRelay)
                    }
                }
            }

            if !host.localAddresses.isEmpty {
                Divider()
                Text("Reachable IPv4 Interfaces")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                ForEach(host.localAddresses, id: \.self) { addr in
                    Text(addr)
                        .font(.caption.monospaced())
                        .textSelection(.enabled)
                }
            }

            if !host.connectedClients.isEmpty {
                Divider()
                Text("Connected Clients")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                ForEach(host.connectedClients) { peer in
                    HStack {
                        Image(systemName: "laptopcomputer.and.iphone")
                        Text(peer.clientName)
                            .fontWeight(.medium)
                        Spacer()
                        Text(peer.peerAddr)
                            .font(.caption.monospaced())
                            .foregroundStyle(.secondary)
                    }
                }
            }
        }
        .padding(16)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
    }

    private func statItem(_ label: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(label)
                .font(.caption2)
                .foregroundStyle(.secondary)
            Text(value)
                .font(.headline.monospaced())
        }
    }
}
#endif
