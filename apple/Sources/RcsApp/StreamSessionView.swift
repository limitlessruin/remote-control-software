import RcsAppleCore
import RcsFFI
import SwiftUI

struct StreamSessionView: View {
    @ObservedObject var client: RcsClientController
    let sessionInfo: FfiSessionInfo

    @State private var showHud: Bool = true
    #if os(iOS)
    @State private var showSoftKeyboard: Bool = false
    #endif

    var body: some View {
        ZStack(alignment: .top) {
            Color.black.ignoresSafeArea()

            MetalVideoView(frameStore: client.frameStore, preferredFPS: 120)
                .ignoresSafeArea()

            #if os(macOS)
            MacInputCaptureView(client: client)
                .ignoresSafeArea()
            #elseif os(iOS)
            IOSInputCaptureView(client: client, showKeyboard: $showSoftKeyboard)
                .ignoresSafeArea()
            #endif

            VStack(spacing: 8) {
                if showHud {
                    hudBar
                } else {
                    HStack {
                        Spacer()
                        Button {
                            withAnimation(.easeInOut(duration: 0.15)) {
                                showHud = true
                            }
                        } label: {
                            Image(systemName: "slider.horizontal.3")
                                .padding(8)
                                .background(.ultraThinMaterial, in: Circle())
                        }
                        .buttonStyle(.plain)
                    }
                }

                Spacer()

                #if os(iOS)
                if showHud {
                    iosQuickKeysBar
                }
                #endif
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 12)
        }
    }

    private var hudBar: some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(sessionInfo.hostName)
                    .font(.caption.weight(.semibold))
                    .lineLimit(1)
                Text("\(sessionInfo.width)×\(sessionInfo.height)")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            }

            routeBadge(sessionInfo.route)

            Divider().frame(height: 22)

            metricPill(label: "FPS", value: String(format: "%.0f", client.metrics.fps))
            metricPill(label: "RTT", value: String(format: "%.1f ms", client.metrics.rttMs))
            metricPill(label: "丢帧", value: "\(client.metrics.videoFramesDropped)")

            Spacer(minLength: 4)

            Button {
                client.isGamingMode.toggle()
            } label: {
                Label(
                    client.isGamingMode ? "游戏锁定" : "办公模式",
                    systemImage: client.isGamingMode ? "gamecontroller.fill" : "cursorarrow"
                )
                .font(.caption.weight(.semibold))
            }
            .buttonStyle(.borderedProminent)
            .tint(client.isGamingMode ? .orange : Color(red: 37 / 255, green: 99 / 255, blue: 235 / 255))
            .controlSize(.small)
            #if os(macOS)
            .help("按 F9 切换办公绝对指针 / 游戏指针锁定模式")
            #endif

            Button {
                client.setAudioMuted(!client.isAudioMuted)
            } label: {
                Image(systemName: client.isAudioMuted ? "speaker.slash.fill" : "speaker.wave.2.fill")
            }
            .buttonStyle(.bordered)
            .controlSize(.small)

            Button {
                client.requestKeyframe()
            } label: {
                Text("IDR")
                    .font(.caption2.weight(.bold))
            }
            .buttonStyle(.bordered)
            .controlSize(.small)

            Button {
                client.sendLocalClipboard()
            } label: {
                Image(systemName: "doc.on.clipboard")
            }
            .buttonStyle(.bordered)
            .controlSize(.small)

            Button {
                withAnimation(.easeInOut(duration: 0.15)) {
                    showHud = false
                }
            } label: {
                Image(systemName: "chevron.up")
            }
            .buttonStyle(.bordered)
            .controlSize(.small)

            Button(role: .destructive) {
                client.disconnect()
            } label: {
                Image(systemName: "xmark.circle.fill")
            }
            .buttonStyle(.borderedProminent)
            .tint(.red)
            .controlSize(.small)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 12))
    }

    private func routeBadge(_ route: FfiConnectionRoute) -> some View {
        let icon: String
        let label: String
        let tint: Color
        switch route {
        case .direct:
            icon = "bolt.fill"
            label = "直连"
            tint = .green
        case .p2pHolePunched:
            icon = "arrow.left.arrow.right"
            label = "P2P"
            tint = .cyan
        case .publicRelay:
            icon = "cloud.fill"
            label = "中继"
            tint = .orange
        }
        return Label(label, systemImage: icon)
            .font(.system(size: 10, weight: .bold, design: .rounded))
            .foregroundStyle(tint)
            .padding(.horizontal, 7)
            .padding(.vertical, 3)
            .background(tint.opacity(0.16), in: Capsule())
    }

    private func metricPill(label: String, value: String) -> some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(label)
                .font(.system(size: 9, weight: .semibold, design: .monospaced))
                .foregroundStyle(.secondary)
            Text(value)
                .font(.system(size: 11, weight: .bold, design: .monospaced))
        }
    }

    #if os(iOS)
    private var iosQuickKeysBar: some View {
        HStack(spacing: 8) {
            quickKeyButton("Esc", hid: 0x29)
            quickKeyButton("Tab", hid: 0x2B)
            quickKeyButton("Win", hid: 0xE3)
            Button("Ctrl+Alt+Del") {
                sendKeyCombo([0xE0, 0xE2, 0x4C])
            }
            .font(.caption.weight(.semibold))
            .buttonStyle(.bordered)
            .controlSize(.small)

            Spacer()

            Button {
                showSoftKeyboard.toggle()
            } label: {
                Label("键盘", systemImage: "keyboard")
                    .font(.caption.weight(.semibold))
            }
            .buttonStyle(.borderedProminent)
            .tint(Color(red: 37 / 255, green: 99 / 255, blue: 235 / 255))
            .controlSize(.small)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 12))
    }

    private func quickKeyButton(_ title: String, hid: UInt16) -> some View {
        Button(title) {
            client.sendInput(.key(hidUsage: hid, pressed: true))
            client.sendInput(.key(hidUsage: hid, pressed: false))
        }
        .font(.caption.weight(.semibold))
        .buttonStyle(.bordered)
        .controlSize(.small)
    }

    private func sendKeyCombo(_ usages: [UInt16]) {
        for hid in usages {
            client.sendInput(.key(hidUsage: hid, pressed: true))
        }
        for hid in usages.reversed() {
            client.sendInput(.key(hidUsage: hid, pressed: false))
        }
    }
    #endif
}
