import RcsAppleCore
import RcsFFI
import SwiftUI

#if os(iOS)
import UIKit
#endif

struct ConnectionView: View {
    @ObservedObject var client: RcsClientController

    @AppStorage("rcs.relayAddr") private var relayAddr: String = "1.13.141.84:29600"
    @AppStorage("rcs.targetDeviceId") private var targetDeviceId: String = ""
    @AppStorage("rcs.forceRelay") private var forceRelay: Bool = false
    @AppStorage("rcs.hostAddr") private var hostAddr: String = "100.112.200.79:29500"
    @AppStorage("rcs.token") private var token: String = "dev-secret"
    @AppStorage("rcs.clientName") private var clientName: String = Self.defaultDeviceName()
    @AppStorage("rcs.profile") private var profileRaw: String = RcsProfileChoice.balanced.rawValue
    @AppStorage("rcs.swapCmdCtrl") private var swapCmdCtrl: Bool = true
    @State private var showToken: Bool = false

    private var selectedProfile: Binding<RcsProfileChoice> {
        Binding(
            get: { RcsProfileChoice(rawValue: profileRaw) ?? .balanced },
            set: { profileRaw = $0.rawValue }
        )
    }

    private var isConnecting: Bool {
        if case .connecting = client.state { return true }
        return false
    }

    private var resolvedClientName: String {
        let trimmed = clientName.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? Self.defaultDeviceName() : trimmed
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                headerCard
                statusBanner
                publicServerCard
                directConnectCard
                sharedSettingsCard
            }
            .frame(maxWidth: 620)
            .padding(24)
            .frame(maxWidth: .infinity)
        }
        .onAppear {
            client.swapCommandAndControl = swapCmdCtrl
            if !relayAddr.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                client.refreshOnlinePeers(relayAddr: relayAddr, token: token)
            }
        }
        .onChange(of: swapCmdCtrl) { _, newValue in
            client.swapCommandAndControl = newValue
        }
    }

    private var headerCard: some View {
        HStack(spacing: 14) {
            Image(systemName: "bolt.horizontal.circle.fill")
                .font(.system(size: 38))
                .foregroundStyle(.tint)
            VStack(alignment: .leading, spacing: 4) {
                Text("Connect to Remote Host")
                    .font(.title2.bold())
                Text("QUIC low-latency H.264 + 48kHz PCM via public P2P/relay discovery or direct IP.")
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
            }
        }
    }

    @ViewBuilder
    private var statusBanner: some View {
        if isConnecting {
            HStack(spacing: 10) {
                ProgressView()
                    .controlSize(.small)
                Text("Connecting over QUIC (Direct / P2P / Encrypted Relay)...")
                    .font(.callout.weight(.medium))
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(12)
            .background(Color.accentColor.opacity(0.12), in: RoundedRectangle(cornerRadius: 10))
        } else if case let .failed(message) = client.state {
            Label(message, systemImage: "exclamationmark.triangle.fill")
                .font(.callout)
                .foregroundStyle(.red)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(12)
                .background(Color.red.opacity(0.1), in: RoundedRectangle(cornerRadius: 10))
        }
    }

    private var publicServerCard: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 8) {
                Image(systemName: "globe")
                    .foregroundStyle(.tint)
                VStack(alignment: .leading, spacing: 2) {
                    Text("Public Server (No Tailscale)")
                        .font(.headline)
                    Text("Auto-discover online devices, punch P2P UDP, or fall back to encrypted QUIC relay.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Relay Server (IP:29600)")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                HStack(spacing: 8) {
                    TextField("1.13.141.84:29600", text: $relayAddr)
                        .textFieldStyle(.roundedBorder)
                        #if os(iOS)
                        .keyboardType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled(true)
                        #endif

                    Button {
                        client.refreshOnlinePeers(relayAddr: relayAddr, token: token)
                    } label: {
                        HStack(spacing: 6) {
                            if client.isRefreshingPeers {
                                ProgressView()
                                    .controlSize(.small)
                            } else {
                                Image(systemName: "arrow.clockwise")
                            }
                            Text("Refresh Online Devices")
                        }
                    }
                    .buttonStyle(.bordered)
                    .disabled(client.isRefreshingPeers || relayAddr.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }

            if let discoveryError = client.peerDiscoveryError {
                Label(discoveryError, systemImage: "exclamationmark.circle.fill")
                    .font(.caption)
                    .foregroundStyle(.orange)
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Color.orange.opacity(0.1), in: RoundedRectangle(cornerRadius: 8))
            }

            if !client.onlinePeers.isEmpty {
                VStack(alignment: .leading, spacing: 8) {
                    Text("Online Devices (\(client.onlinePeers.count))")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.secondary)

                    ForEach(client.onlinePeers, id: \.deviceId) { peer in
                        onlinePeerCard(peer)
                    }
                }
            } else if !relayAddr.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                && !client.isRefreshingPeers
                && client.peerDiscoveryError == nil
            {
                Text("No online devices registered on this relay server yet.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .padding(.vertical, 4)
            }

            Divider()

            VStack(alignment: .leading, spacing: 8) {
                Text("Connect by Device ID")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)

                HStack(spacing: 8) {
                    TextField("XXX-XXX-XXX", text: $targetDeviceId)
                        .textFieldStyle(.roundedBorder)
                        .font(.body.monospaced())
                        #if os(iOS)
                        .keyboardType(.numbersAndPunctuation)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled(true)
                        #endif

                    Button {
                        connectViaPublicRelay(deviceId: targetDeviceId)
                    } label: {
                        Label("Connect", systemImage: "paperplane.fill")
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(
                        isConnecting
                            || relayAddr.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                            || targetDeviceId.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                    )
                }

                Toggle(isOn: $forceRelay) {
                    Text("Force Encrypted Relay (skip P2P hole-punching)")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        }
        .padding(18)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 14))
    }

    private func onlinePeerCard(_ peer: FfiPeerInfo) -> some View {
        Button {
            targetDeviceId = peer.deviceId
            connectViaPublicRelay(deviceId: peer.deviceId)
        } label: {
            HStack(spacing: 12) {
                Image(systemName: platformSymbol(for: peer.platform))
                    .font(.title3)
                    .foregroundStyle(.tint)
                    .frame(width: 28)

                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(peer.name)
                            .font(.subheadline.weight(.semibold))
                            .foregroundStyle(.primary)
                            .lineLimit(1)

                        Text(peer.platform.uppercased())
                            .font(.system(size: 10, weight: .bold, design: .rounded))
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(Color.accentColor.opacity(0.15), in: Capsule())
                            .foregroundStyle(.tint)
                    }

                    Text("ID: \(peer.deviceId)")
                        .font(.caption.monospaced())
                        .foregroundStyle(.secondary)
                }

                Spacer()

                Label("Connect", systemImage: "play.fill")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.tint)
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color.primary.opacity(0.05), in: RoundedRectangle(cornerRadius: 10))
            .overlay(
                RoundedRectangle(cornerRadius: 10)
                    .strokeBorder(Color.primary.opacity(0.1), lineWidth: 1)
            )
        }
        .buttonStyle(.plain)
        .disabled(isConnecting)
    }

    private var directConnectCard: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 8) {
                Image(systemName: "network")
                    .foregroundStyle(.secondary)
                Text("Direct IP Mode (LAN / Tailscale)")
                    .font(.headline)
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Host Address (IP:Port)")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                TextField("100.112.200.79:29500", text: $hostAddr)
                    .textFieldStyle(.roundedBorder)
                    #if os(iOS)
                    .keyboardType(.URL)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled(true)
                    #endif
                HStack(spacing: 8) {
                    quickPresetButton("Tailscale Win", addr: "100.112.200.79:29500")
                    quickPresetButton("Localhost", addr: "127.0.0.1:29500")
                }
            }

            Button {
                client.swapCommandAndControl = swapCmdCtrl
                client.connect(
                    serverAddr: hostAddr,
                    token: token,
                    clientName: resolvedClientName,
                    profile: selectedProfile.wrappedValue
                )
            } label: {
                HStack {
                    if isConnecting {
                        ProgressView()
                            .controlSize(.small)
                        Text("Connecting over QUIC...")
                    } else {
                        Image(systemName: "play.fill")
                        Text("Connect Direct IP")
                    }
                }
                .font(.headline)
                .frame(maxWidth: .infinity)
                .padding(.vertical, 6)
            }
            .buttonStyle(.borderedProminent)
            .disabled(isConnecting)
        }
        .padding(18)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 14))
    }

    private var sharedSettingsCard: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Session Settings")
                .font(.headline)

            VStack(alignment: .leading, spacing: 6) {
                Text("Access Token")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                HStack {
                    if showToken {
                        TextField("dev-secret", text: $token)
                            .textFieldStyle(.roundedBorder)
                            #if os(iOS)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled(true)
                            #endif
                    } else {
                        SecureField("dev-secret", text: $token)
                            .textFieldStyle(.roundedBorder)
                    }
                    Button {
                        showToken.toggle()
                    } label: {
                        Image(systemName: showToken ? "eye.slash" : "eye")
                    }
                    .buttonStyle(.bordered)
                }
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Client Name")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                TextField("Apple Client", text: $clientName)
                    .textFieldStyle(.roundedBorder)
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Stream Profile")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                Picker("Stream Profile", selection: selectedProfile) {
                    ForEach(RcsProfileChoice.allCases) { profile in
                        Text(profile.rawValue).tag(profile)
                    }
                }
                .pickerStyle(.segmented)
                Text(profileHint(selectedProfile.wrappedValue))
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            Toggle(isOn: $swapCmdCtrl) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Swap Cmd ↔ Ctrl")
                        .font(.subheadline)
                    Text("Recommended when controlling a Windows host from macOS or iPadOS.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        }
        .padding(18)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 14))
    }

    private func connectViaPublicRelay(deviceId: String) {
        client.swapCommandAndControl = swapCmdCtrl
        client.connectViaRelay(
            relayAddr: relayAddr,
            deviceId: deviceId,
            token: token,
            clientName: resolvedClientName,
            profile: selectedProfile.wrappedValue,
            forceRelay: forceRelay
        )
    }

    private func platformSymbol(for platform: String) -> String {
        switch platform.lowercased() {
        case let p where p.contains("mac"):
            return "laptopcomputer"
        case let p where p.contains("win"):
            return "desktopcomputer"
        case let p where p.contains("ipad"):
            return "ipad"
        case let p where p.contains("ios") || p.contains("iphone"):
            return "iphone"
        default:
            return "server.rack"
        }
    }

    private func quickPresetButton(_ title: String, addr: String) -> some View {
        Button(title) {
            hostAddr = addr
        }
        .font(.caption)
        .buttonStyle(.bordered)
        .controlSize(.small)
    }

    private func profileHint(_ profile: RcsProfileChoice) -> String {
        switch profile {
        case .office:
            return "Office: 60 fps, 8 Mbps, absolute pointer precision."
        case .balanced:
            return "Balanced: 60 fps, 12 Mbps, crisp desktop & responsive media."
        case .gaming:
            return "Gaming: up to 120 fps, 20 Mbps, pointer lock & relative mouse deltas."
        }
    }

    private static func defaultDeviceName() -> String {
        RcsClientController.defaultClientName()
    }
}
