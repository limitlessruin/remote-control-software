import RcsAppleCore
import RcsFFI
import SwiftUI
#if os(macOS)
import AppKit
#endif

struct ContentView: View {
    @ObservedObject var client: RcsClientController
    @ObservedObject var store: RcsAppStore
    #if os(macOS)
    @ObservedObject var host: RcsHostController
    @State private var isFullScreen = false

    private var isStreaming: Bool {
        client.state.session != nil
    }
    #endif

    var body: some View {
        #if os(macOS)
        content.modifier(MainWindowSizing(isStreaming: isStreaming, isFullScreen: $isFullScreen))
        #else
        content
        #endif
    }

    @ViewBuilder
    private var content: some View {
        // One branch for both, so that the last picture stays while the session is brought back.
        if let info = client.state.session {
            StreamSessionView(client: client, sessionInfo: info)
                #if os(iOS)
                // Not the keyboard, or it covers the button that closes it.
                .ignoresSafeArea(.container)
                .statusBarHidden(true)
                #endif
        } else {
            #if os(macOS)
            VStack(spacing: 0) {
                if !host.hasScreenRecordingPermission || !host.hasAccessibilityPermission {
                    HStack(spacing: 10) {
                        Image(systemName: "lock.shield").foregroundStyle(Color.accentColor)
                        Text(!host.hasScreenRecordingPermission
                             ? "要让其他设备查看这台 Mac，请先允许 RCS 录制屏幕。"
                             : "未授权键鼠控制，远端可以看画面，但无法移动鼠标、点击或输入。")
                            .font(.callout)
                        Spacer()
                        Button("设置权限") {
                            host.refreshPermissions()
                            store.permissionGuide = HostPermissionRequest()
                        }
                    }
                    .padding(.horizontal, 18)
                    .padding(.vertical, 10)
                    .background(Color.accentColor.opacity(0.07))
                    Divider()
                }
                RcsWebUIView(client: client, store: store, host: host)
            }
            .background(Color(red: 223 / 255, green: 229 / 255, blue: 245 / 255))
            .preferredColorScheme(.light)
            .sheet(item: $store.permissionGuide) { request in
                HostPermissionGuide(host: host, request: request)
            }
            .onChange(of: host.connectedClients.count) { _, count in
                if count > 0 { host.refreshPermissions() }
            }
            #else
            RcsWebUIView(client: client, store: store)
                .ignoresSafeArea()
            #endif
        }
    }
}

#if os(macOS)
struct HostPermissionRequest: Identifiable {
    let id = UUID()
    // Reviewing permissions from Settings must never start sharing the screen.
    var start: (() -> Void)? = nil
}

private struct HostPermissionGuide: View {
    @ObservedObject var host: RcsHostController
    let request: HostPermissionRequest
    @Environment(\.dismiss) private var dismiss
    @State private var settingsUnavailable = false
    @State private var checked = false

    private var ready: Bool {
        host.hasScreenRecordingPermission && host.hasAccessibilityPermission
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Label("设置 Mac 被控权限", systemImage: "lock.shield")
                .font(.title2.bold())
            Text(ready ? "两项权限已就绪。" : "在「系统设置 → 隐私与安全」中打开 RCS 旁边的开关。回到这里会自动检查。")
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            VStack(spacing: 0) {
                permissionRow("屏幕录制", icon: "display", detail: "让远端看到这台 Mac 的画面。",
                              granted: host.hasScreenRecordingPermission) {
                    if !ScreenCaptureHost.requestScreenCapturePermission() {
                        openSettings("Privacy_ScreenCapture")
                    }
                }
                Divider().padding(.leading, 56)
                permissionRow("辅助功能（无障碍）", icon: "cursorarrow.click", detail: "允许远端移动鼠标、点击和使用键盘。",
                              granted: host.hasAccessibilityPermission) {
                    CGEventInputInjector.promptAccessibilityPermission()
                    openSettings("Privacy_Accessibility")
                }
            }
            .background(Color.secondary.opacity(0.06), in: RoundedRectangle(cornerRadius: 12))
            if !ready {
                if settingsUnavailable {
                    Text("未能打开设置，请从苹果菜单手动进入「系统设置 → 隐私与安全」。")
                        .foregroundStyle(.red)
                }
                Text("列表里没有 RCS？点「＋」添加「应用程序」中的 RCS。更新后若开关已开却仍无效，请移除旧条目，重新添加 RCS，并按系统提示退出再打开。")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            HStack {
                Button {
                    host.refreshPermissions()
                    checked = true
                } label: {
                    Label("重新检查", systemImage: "arrow.clockwise")
                }
                if checked && !ready {
                    Text("仍缺权限").font(.caption).foregroundStyle(.secondary)
                }
                Spacer()
                if let start = request.start, !host.isRunning {
                    Button("暂不开启") { dismiss() }.keyboardShortcut(.cancelAction)
                    Button(host.hasScreenRecordingPermission && !host.hasAccessibilityPermission
                           ? "暂不授权键鼠，先共享画面" : "开启本机被控") {
                        dismiss()
                        start()
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(!host.hasScreenRecordingPermission)
                } else {
                    Button(ready ? "完成" : "稍后设置") { dismiss() }
                        .keyboardShortcut(.cancelAction)
                }
            }
        }
        .padding(24)
        .frame(width: 520)
    }

    private func permissionRow(_ name: String, icon: String, detail: String, granted: Bool,
                               action: @escaping () -> Void) -> some View {
        HStack(spacing: 12) {
            Image(systemName: icon)
                .font(.title2)
                .frame(width: 28)
                .foregroundStyle(Color.accentColor)
            VStack(alignment: .leading, spacing: 4) {
                Text(name).font(.headline)
                Text(detail).font(.callout).foregroundStyle(.secondary)
            }
            Spacer()
            if granted {
                Label("已授权", systemImage: "checkmark.circle.fill").foregroundStyle(.green)
            } else {
                Button("去开启") {
                    checked = false
                    action()
                    host.refreshPermissions()
                }
                .accessibilityLabel("开启\(name)")
            }
        }
        .padding(16)
    }

    private func openSettings(_ pane: String) {
        guard let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?\(pane)") else { return }
        settingsUnavailable = !NSWorkspace.shared.open(url)
    }
}
#endif
