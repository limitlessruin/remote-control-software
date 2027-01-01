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
    @State private var powerAction: FfiPowerAction?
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
    @AppStorage private var stretchVideo: Bool
    /// The whole screen, whether or not the keyboard is open.
    @State private var screenSize = CGSize.zero
    @AppStorage private var touchMode: TouchMode
    #endif

    init(client: RcsClientController, sessionInfo: FfiSessionInfo) {
        self.client = client
        self.sessionInfo = sessionInfo
        #if os(iOS)
        // Each computer keeps its own. A new one starts with what was last used for all.
        let (stored, key) = (UserDefaults.standard, client.deviceKey)
        _stretchVideo = AppStorage(wrappedValue: stored.object(forKey: "rcs.stretchVideo") as? Bool ?? true,
                                   "rcs.stretchVideo." + key)
        _touchMode = AppStorage(wrappedValue: stored.string(forKey: "rcs.touchMode").flatMap(TouchMode.init) ?? .mouse,
                                "rcs.touchMode." + key)
        #endif
    }

    var body: some View {
        ZStack(alignment: .top) {
            Color.black.ignoresSafeArea()

            #if os(iOS)
            GeometryReader { geo in
                Color.clear.onChange(of: geo.size, initial: true) { _, size in screenSize = size }
            }
            .ignoresSafeArea()
            #endif

            MetalVideoView(frameStore: client.frameStore, preferredFPS: 120)
                .ignoresSafeArea(pictureRegions)

            #if os(macOS)
            MacInputCaptureView(client: client, menuOpen: $showHud)
                .ignoresSafeArea()
            #elseif os(iOS)
            IOSInputCaptureView(client: client, showKeyboard: $showSoftKeyboard,
                                touchMode: $touchMode, stretch: stretchVideo)
                .ignoresSafeArea(pictureRegions)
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
                    .frame(width: min(330, max(1, w - 32)), height: min(menuHeight, max(1, h - bottomReserve)))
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
            if showHud || showSoftKeyboard {
                VStack { Spacer(); iosQuickKeysBar }.padding(.horizontal, 14).padding(.bottom, showSoftKeyboard ? 8 : 26)
            } else if hasRoomBelow {
                VStack { Spacer(); shortcutBar }.padding(.horizontal, 8).padding(.bottom, 8)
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
            powerAction = nil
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
        .alert(powerAction == .restart ? "重启这台电脑？" : "让这台电脑睡眠？",
               isPresented: Binding(get: { powerAction != nil }, set: { if !$0 { powerAction = nil } }),
               presenting: powerAction) { action in
            Button(action == .restart ? "重启" : "睡眠", role: .destructive) { client.power(action) }
            Button("取消", role: .cancel) {}
        } message: { _ in Text(powerWarning) }
    }

    private var powerWarning: String {
        switch powerAction {
        case .restart:
            "连接会断开。请先保存文件；有未保存的内容时，重启可能停下来等人处理。重启后需要在电脑前登录系统并运行 RCS，才能再次连接。"
        default:
            "连接会断开。睡眠后无法远程唤醒，需要有人在电脑前按键盘或电源键。"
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

    private var pictureRegions: SafeAreaRegions {
        #if os(iOS)
        // With black bars to spare, the picture moves up so the keyboard does not cover it.
        return hasRoomBelow ? .container : .all
        #else
        return .all
        #endif
    }

    #if os(iOS)
    /// Whether the black bar under the picture can hold the shortcuts, as on a phone held upright.
    private var hasRoomBelow: Bool {
        guard client.videoSize.width > 0, screenSize.width > 0 else { return false }
        let picture = AspectFitMapper.videoRect(videoSize: client.videoSize, viewSize: screenSize, stretch: stretchVideo)
        return screenSize.height - picture.maxY >= 110
    }

    private var shortcutBar: some View {
        HStack(spacing: 0) {
            shortcut("展开所有窗口", "rectangle.3.group", perform: showAllWindows)
            shortcut("显示桌面", "menubar.dock.rectangle", perform: showDesktop)
            shortcut("键盘", "keyboard") { showSoftKeyboard = true }
            shortcut("操作", "switch.2") { showHud = true }
        }
    }

    private func shortcut(_ label: String, _ icon: String, perform: @escaping () -> Void) -> some View {
        Button(action: perform) {
            VStack(spacing: 6) {
                Image(systemName: icon).font(.title3).frame(height: 24)
                Text(label).font(.caption2).lineLimit(1).minimumScaleFactor(0.7)
            }
            .foregroundStyle(.white.opacity(0.75))
            .frame(maxWidth: .infinity, minHeight: 56)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    /// Task view on Windows, Mission Control on a Mac.
    private func showAllWindows() { sendKeyCombo(client.hostIsMac ? [0xE0, 0x52] : [0xE3, 0x2B]) }
    private func showDesktop() { sendKeyCombo(client.hostIsMac ? [0x44] : [0xE3, 0x07]) }

    private var touchModeHint: String {
        switch touchMode {
        case .mouse: "拖动鼠标移动指针，按住左键再滑可以拖动窗口"
        case .direct: "点哪里就点到哪里，长按或双指轻点是右键"
        }
    }
    #endif

    private var menuHeight: CGFloat {
        let height: CGFloat = (sessionInfo.canScale ? 364 : 300) + (client.display == nil ? 0 : 32)
        #if os(iOS)
        return height + 88
        #else
        return height
        #endif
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
                routeBadge(client.activeRoute ?? sessionInfo.route)
                Spacer()
                Button { showHud = false } label: { Image(systemName: "xmark").frame(width: 26, height: 26) }
                    .accessibilityLabel("收起菜单")
            }
            HStack {
                metricPill(label: "分辨率", value: pictureSize)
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
            if let display = client.display { resolutionMenu(display) }
            if sessionInfo.canScale {
                Text("画面清晰度").font(.caption.weight(.semibold))
                Picker("画面清晰度", selection: Binding(get: { client.maxHeight }, set: { client.setMaxHeight($0) })) {
                    Text("原画").tag(UInt32(0))
                    // The choice made before connecting stays visible even if it changes nothing here.
                    ForEach([1440, 1080, 720].filter { $0 < sessionInfo.height || $0 == client.maxHeight }, id: \.self) {
                        Text(verbatim: "\($0)p").tag($0)
                    }
                }.pickerStyle(.segmented).labelsHidden()
            }
            #if os(iOS)
            Text("触控方式").font(.caption.weight(.semibold))
            Picker("触控方式", selection: Binding(get: { touchMode }, set: {
                touchMode = $0
                client.isGamingMode = false
            })) {
                Text("虚拟鼠标").tag(TouchMode.mouse)
                Text("直接点按").tag(TouchMode.direct)
            }.pickerStyle(.segmented).labelsHidden()
            Text(touchModeHint)
                .font(.caption2).foregroundStyle(.secondary)
            #endif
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
                if sessionInfo.canPower {
                    Menu {
                        Button("睡眠…", systemImage: "moon") { powerAction = .sleep }
                        Button("重启…", systemImage: "restart") { powerAction = .restart }
                    } label: { Label("电源", systemImage: "power") }
                        .fixedSize()
                    Spacer()
                }
                Button("断开连接", role: .destructive) { confirmDisconnect = true }
                    .foregroundStyle(.red)
            }.font(.subheadline)
        }
        .buttonStyle(.plain)
        .padding(16)
    }

    private func resolutionMenu(_ display: FfiDisplayInfo) -> some View {
        HStack {
            Text("分辨率").font(.caption.weight(.semibold))
            Spacer()
            if client.isChangingResolution { ProgressView().controlSize(.small) }
            Menu {
                Picker("分辨率", selection: Binding(get: { client.resolution }, set: { client.setResolution($0) })) {
                    Text(verbatim: "跟随被控端（\(display.original.width) × \(display.original.height)）")
                        .tag(FfiResolution.original)
                    Text("跟随当前显示屏").tag(FfiResolution.shape(size: ownScreen))
                    ForEach(display.sizes, id: \.self) { size in
                        Text(verbatim: "\(size.width) × \(size.height)").tag(FfiResolution.listed(size: size))
                    }
                }.pickerStyle(.inline).labelsHidden()
            } label: {
                HStack(spacing: 4) {
                    switch client.resolution {
                    case .original: Text("跟随被控端")
                    case .shape: Text(verbatim: "跟随当前屏 \(display.current.width) × \(display.current.height)")
                    case .listed: Text(verbatim: "\(display.current.width) × \(display.current.height)")
                    }
                    Image(systemName: "chevron.up.chevron.down").font(.caption2)
                }.font(.caption.weight(.semibold))
            }
            .fixedSize()
            .disabled(client.isChangingResolution)
        }
    }

    /// In landscape, because that is how a desktop is used.
    private var ownScreen: FfiSize {
        #if os(iOS)
        let size = UIScreen.main.nativeBounds.size
        #else
        let size = (NSApp.keyWindow?.screen ?? NSScreen.main)?.frame.size ?? CGSize(width: 1920, height: 1080)
        #endif
        return FfiSize(width: UInt32(max(size.width, size.height)), height: UInt32(min(size.width, size.height)))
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

    private var pictureSize: String {
        let size = client.videoSize
        guard size.width > 0 else { return "\(sessionInfo.width)×\(sessionInfo.height)" }
        return "\(Int(size.width))×\(Int(size.height))"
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
            if !hasRoomBelow {
                // Without the bar under the picture these are only reachable here.
                Button("所有窗口", action: showAllWindows)
                    .font(.caption.weight(.semibold)).buttonStyle(.bordered).controlSize(.small)
                Button("桌面", action: showDesktop)
                    .font(.caption.weight(.semibold)).buttonStyle(.bordered).controlSize(.small)
            }

            Spacer()

            Button {
                showSoftKeyboard.toggle()
            } label: {
                Label(showSoftKeyboard ? "收起" : "键盘",
                      systemImage: showSoftKeyboard ? "keyboard.chevron.compact.down" : "keyboard")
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
