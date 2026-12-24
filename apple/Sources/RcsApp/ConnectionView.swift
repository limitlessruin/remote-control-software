import RcsAppleCore
import SwiftUI

#if os(iOS)
import UIKit
#endif

struct ConnectionView: View {
    @ObservedObject var client: RcsClientController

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

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                headerCard
                connectionFormCard
                actionSection
            }
            .frame(maxWidth: 560)
            .padding(24)
            .frame(maxWidth: .infinity)
        }
        .onAppear {
            client.swapCommandAndControl = swapCmdCtrl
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
                Text("QUIC low-latency H.264 + 48kHz PCM streaming over LAN or Tailscale.")
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
            }
        }
    }

    private var connectionFormCard: some View {
        VStack(alignment: .leading, spacing: 14) {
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

    private var actionSection: some View {
        VStack(alignment: .leading, spacing: 12) {
            if case let .failed(message) = client.state {
                Label(message, systemImage: "exclamationmark.triangle.fill")
                    .font(.callout)
                    .foregroundStyle(.red)
                    .padding(12)
                    .background(Color.red.opacity(0.1), in: RoundedRectangle(cornerRadius: 10))
            }

            Button {
                client.swapCommandAndControl = swapCmdCtrl
                client.connect(
                    serverAddr: hostAddr,
                    token: token,
                    clientName: clientName.isEmpty ? Self.defaultDeviceName() : clientName,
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
                        Text("Connect")
                    }
                }
                .font(.headline)
                .frame(maxWidth: .infinity)
                .padding(.vertical, 6)
            }
            .buttonStyle(.borderedProminent)
            .disabled(isConnecting)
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
        #if os(macOS)
        return Host.current().localizedName ?? "Mac Client"
        #elseif os(iOS)
        return UIDevice.current.name
        #else
        return "Apple Client"
        #endif
    }
}
