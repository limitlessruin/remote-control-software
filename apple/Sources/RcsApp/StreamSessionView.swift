import RcsAppleCore
import RcsFFI
import SwiftUI

struct StreamSessionView: View {
    @ObservedObject var client: RcsClientController
    let sessionInfo: FfiSessionInfo

    @State private var showHud = false
    @State private var dockRight = true
    @State private var verticalPosition: CGFloat = 0.2
    @GestureState private var drag = CGSize.zero
    @State private var confirmDisconnect = false
    #if os(macOS)
    @State private var normalFrame: CGRect?
    @State private var compactWindow: NSWindow?

    private func restoreWindow() {
        guard let window = compactWindow, let frame = normalFrame else { return }
        window.level = .normal
        if !window.styleMask.contains(.fullScreen) {
            window.setFrame(frame, display: true)
        }
        normalFrame = nil
        compactWindow = nil
    }

    private func toggleCompact() {
        if normalFrame != nil {
            restoreWindow()
        } else if let window = NSApp.keyWindow, let screen = window.screen,
                  !window.styleMask.contains(.fullScreen) {
            normalFrame = window.frame
            compactWindow = window
            let size = window.frameRect(forContentRect: CGRect(origin: .zero, size: MainWindowMetrics.streamMinSize)).size
            let visible = screen.visibleFrame
            window.setFrame(CGRect(x: visible.maxX - size.width - 16, y: visible.minY + 16,
                                   width: size.width, height: size.height), display: true)
            window.level = .floating
        }
        showHud = false
    }
    #endif
    #if os(iOS)
    @State private var showSoftKeyboard: Bool = false
    @AppStorage("rcs.stretchVideo") private var stretchVideo = true
    #endif

    var body: some View {
        ZStack(alignment: .top) {
            Color.black.ignoresSafeArea()

            MetalVideoView(frameStore: client.frameStore, preferredFPS: 120)
                .ignoresSafeArea()

            #if os(macOS)
            MacInputCaptureView(client: client, menuOpen: $showHud)
                .ignoresSafeArea()
            #elseif os(iOS)
            IOSInputCaptureView(client: client, showKeyboard: $showSoftKeyboard)
                .ignoresSafeArea()
            #endif

            GeometryReader { geo in
                let w = geo.size.width
                let h = geo.size.height
                let x = dockRight ? w - 42 : 42
                let y = 64 + max(0, h - 128) * verticalPosition
                if showHud {
                    Color.black.opacity(0.12)
                        .contentShape(Rectangle())
                        .onTapGesture { showHud = false }
                    ScrollView {
                        controls(viewSize: geo.size)
                    }
                    .frame(width: min(330, max(1, w - 32)), height: min(300, max(1, h - bottomReserve)))
                    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 20))
                    .shadow(color: .black.opacity(0.25), radius: 14)
                    .padding(.horizontal, 16)
                    .padding(.top, 56)
                    .frame(maxWidth: .infinity, alignment: dockRight ? .trailing : .leading)
                } else {
                    Button { showHud = true } label: {
                        VStack(spacing: 2) {
                            Image(systemName: "slider.horizontal.3").font(.headline)
                            Text(String(format: "%.0f ms", client.metrics.rttMs))
                                .font(.system(size: 10, weight: .semibold, design: .rounded))
                        }
                        .foregroundStyle(.white)
                        .frame(width: 54, height: 54)
                        .background(Color.indigo.opacity(0.88), in: Circle())
                        .overlay(Circle().stroke(.white.opacity(0.35)))
                        .shadow(radius: 5)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("打开远控菜单")
                    .position(x: min(w - 30, max(30, x + drag.width)),
                              y: min(h - 32, max(32, y + drag.height)))
                    .simultaneousGesture(DragGesture(minimumDistance: 6, coordinateSpace: .named("stream"))
                        .updating($drag) { event, offset, _ in offset = event.translation }
                        .onEnded { event in
                            dockRight = x + event.translation.width > w / 2
                            verticalPosition = min(1, max(0, (y + event.translation.height - 64) / max(1, h - 128)))
                        })
                }
            }
            .coordinateSpace(name: "stream")
            #if os(iOS)
            if showHud {
                VStack { Spacer(); iosQuickKeysBar }.padding(.horizontal, 14).padding(.bottom, 26)
            }
            #endif
            if client.isUnstable && !client.state.isReconnecting {
                Label("网络不稳定，正在等待对方回应", systemImage: "wifi.exclamationmark")
                    .font(.caption.weight(.semibold))
                    .padding(.horizontal, 14)
                    .padding(.vertical, 8)
                    .background(.regularMaterial, in: Capsule())
                    .padding(.top, 12)
                    #if os(iOS)
                    .safeAreaPadding(.top)
                    #endif
                    .allowsHitTesting(false)
                    .transition(.opacity)
            }
            if client.state.isReconnecting { reconnectNotice }
        }
        .animation(.easeOut(duration: 0.2), value: client.isUnstable)
        .onChange(of: client.state.isReconnecting) { _, lost in
            guard lost else { return }
            showHud = false
            confirmDisconnect = false
        }
        #if os(iOS)
        .onAppear { client.frameStore.stretchesToFill = stretchVideo }
        #endif
        #if os(macOS)
        .onDisappear { restoreWindow() }
        #endif
        // An alert is centred; iPad shows a confirmation dialog as a popover in the view's corner.
        .alert("结束本次远程控制？", isPresented: $confirmDisconnect) {
            Button("断开连接", role: .destructive) { client.disconnect() }
            Button("取消", role: .cancel) {}
        }
    }

    private var reconnectNotice: some View {
        ZStack {
            Color.black.opacity(0.35).ignoresSafeArea().contentShape(Rectangle())
            VStack(spacing: 14) {
                ProgressView().controlSize(.large)
                Text("正在重连…").font(.headline)
                Text("网络中断，画面停在断开前的一刻").font(.caption).foregroundStyle(.secondary)
                Button("断开连接", role: .destructive) { client.disconnect() }
                    .buttonStyle(.bordered)
                    .keyboardShortcut(.cancelAction)
            }
            .padding(24)
            .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 20))
            .shadow(color: .black.opacity(0.25), radius: 14)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("正在重连")
    }

    private var bottomReserve: CGFloat {
        #if os(iOS)
        return 130
        #else
        return 70
        #endif
    }

    private func controls(viewSize: CGSize) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text(sessionInfo.hostName).font(.headline).lineLimit(1)
                routeBadge(sessionInfo.route)
                Spacer()
                Button { showHud = false } label: { Image(systemName: "xmark").frame(width: 26, height: 26) }
                    .accessibilityLabel("收起菜单")
            }
            HStack {
                metricPill(label: "分辨率", value: "\(sessionInfo.width)×\(sessionInfo.height)")
                Spacer()
                metricPill(label: "FPS", value: String(format: "%.0f", client.metrics.fps))
                Spacer()
                metricPill(label: "RTT", value: String(format: "%.1f ms", client.metrics.rttMs))
                Spacer()
                metricPill(label: "丢帧", value: "\(client.metrics.videoFramesDropped)")
            }
            Divider()
            Text("码率上限 · Mbps").font(.caption.weight(.semibold))
            Picker("码率上限", selection: Binding(get: { client.bitrateLimit }, set: { client.setBitrateLimit($0) })) {
                ForEach([0, 4, 8, 12, 20], id: \.self) { rate in
                    Text(rate == 0 ? "自动" : String(rate)).tag(UInt32(rate * 1000))
                }
            }.pickerStyle(.segmented).labelsHidden()
            if let error = client.qualityError { Text(error).foregroundStyle(.red).font(.caption) }
            HStack {
                quickAction(client.isGamingMode ? "游戏锁定" : "自由指针",
                            client.isGamingMode ? "gamecontroller.fill" : "cursorarrow") {
                    client.isGamingMode.toggle()
                    showHud = false
                }
                quickAction(client.isAudioMuted ? "已静音" : "声音开",
                            client.isAudioMuted ? "speaker.slash.fill" : "speaker.wave.2.fill") {
                    client.setAudioMuted(!client.isAudioMuted)
                }
                if sessionInfo.canSwitchDisplay {
                    quickAction("下一屏", "display.2") {
                        client.sendInput(.nextDisplay)
                        showHud = false
                    }
                }
                quickAction("刷新画面", "arrow.clockwise") { client.requestKeyframe() }
                quickAction("发剪贴板", "doc.on.clipboard") { client.sendLocalClipboard() }
            }
            HStack {
                #if os(macOS)
                Button(normalFrame == nil ? "置顶小窗" : "还原窗口") { toggleCompact() }
                    .disabled(NSApp.keyWindow?.styleMask.contains(.fullScreen) == true)
                Button("切换全屏") {
                    restoreWindow()
                    NSApp.keyWindow?.toggleFullScreen(nil)
                    showHud = false
                }
                #else
                Button(stretchVideo ? "保持比例" : "铺满屏幕") {
                    stretchVideo.toggle()
                    client.frameStore.stretchesToFill = stretchVideo
                    showHud = false
                }
                .disabled(!AspectFitMapper.canStretch(videoSize: client.videoSize, viewSize: viewSize))
                #endif
                Spacer()
                Button("断开连接", role: .destructive) { confirmDisconnect = true }
                    .foregroundStyle(.red)
            }.font(.subheadline)
        }
        .buttonStyle(.plain)
        .padding(16)
    }

    private func quickAction(_ label: String, _ icon: String, perform: @escaping () -> Void) -> some View {
        Button(action: perform) {
            VStack(spacing: 6) {
                Image(systemName: icon).font(.body)
                Text(label).font(.caption2).lineLimit(1).minimumScaleFactor(0.7)
            }
            .frame(maxWidth: .infinity, minHeight: 52)
            .background(.primary.opacity(0.07), in: RoundedRectangle(cornerRadius: 10))
        }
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
