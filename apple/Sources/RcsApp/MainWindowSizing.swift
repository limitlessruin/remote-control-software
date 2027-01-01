#if os(macOS)
import AppKit
import RcsAppleCore
import SwiftUI

enum MainWindowMetrics {
    /// 主界面固定尺寸，与 Windows 端 `HOME_WIDTH` / `HOME_HEIGHT` 保持一致。
    static let homeSize = CGSize(width: 1000, height: 640)
    static let streamMinSize = CGSize(width: 640, height: 400)
}

/// Closing the main window leaves RCS in the menu bar, so that this Mac stays reachable.
@MainActor
enum MainWindow {
    private static weak var window: NSWindow?
    private static let closer = Closer()
    private static var hideAfterFullScreen = false
    /// Opens a new window if the old one is gone.
    static var reopen: (() -> Void)?
    static var endSession: (() -> Void)?
    static var startHidden = false

    fileprivate static func adopt(_ newWindow: NSWindow) {
        guard window !== newWindow else { return }
        window = newWindow
        newWindow.isRestorable = false
        let close = newWindow.standardWindowButton(.closeButton)
        close?.target = closer
        close?.action = #selector(Closer.close)
        if startHidden {
            startHidden = false
            // SwiftUI still has to put it on the screen.
            DispatchQueue.main.async { hide() }
        }
    }

    static func show() {
        startHidden = false
        hideAfterFullScreen = false
        NSApp.setActivationPolicy(.regular)
        if let window {
            window.makeKeyAndOrderFront(nil)
        } else {
            reopen?()
        }
        NSApp.activate(ignoringOtherApps: true)
    }

    static func hide() {
        guard let window else { return }
        // A session nobody sees must not keep running; ending it also leaves full screen.
        endSession?()
        if window.styleMask.contains(.fullScreen) {
            hideAfterFullScreen = true
            return
        }
        window.orderOut(nil)
        NSApp.setActivationPolicy(.accessory)
    }

    fileprivate static func leftFullScreen() {
        guard hideAfterFullScreen else { return }
        hideAfterFullScreen = false
        hide()
    }

    fileprivate static func closed(_ old: NSWindow) {
        guard old === window else { return }
        window = nil
        endSession?()
        NSApp.setActivationPolicy(.accessory)
    }

    private final class Closer: NSObject {
        @MainActor @objc func close() { MainWindow.hide() }
    }
}

final class MacAppDelegate: NSObject, NSApplicationDelegate {
    func applicationWillFinishLaunching(_ notification: Notification) {
        let event = NSAppleEventManager.shared().currentAppleEvent
        MainWindow.startHidden = event?.eventID == AEEventID(kAEOpenApplication)
            && event?.paramDescriptor(forKeyword: AEKeyword(keyAEPropData))?.enumCodeValue
                == OSType(keyAELaunchedAsLogInItem)
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows: Bool) -> Bool {
        MainWindow.show()
        return false
    }
}

struct MenuBarMenu: View {
    @ObservedObject var host: RcsHostController

    var body: some View {
        Text(host.isRunning ? "正在允许控制本机" : "未开启被控")
        Divider()
        Button("打开 RCS") { MainWindow.show() }
        Button("退出（停止被控）") { NSApp.terminate(nil) }
    }
}

/// 主界面锁定尺寸且禁止全屏；进入串流后放开缩放与全屏，断开时自动退出全屏并恢复。
struct MainWindowSizing: ViewModifier {
    let isStreaming: Bool
    @Binding var isFullScreen: Bool

    /// 退出全屏的动画结束前保持可伸缩，否则内容会被锁在全屏窗口中央。
    private var isLocked: Bool { !isStreaming && !isFullScreen }

    func body(content: Content) -> some View {
        content
            .frame(
                minWidth: isLocked ? MainWindowMetrics.homeSize.width : MainWindowMetrics.streamMinSize.width,
                maxWidth: isLocked ? MainWindowMetrics.homeSize.width : .infinity,
                minHeight: isLocked ? MainWindowMetrics.homeSize.height : MainWindowMetrics.streamMinSize.height,
                maxHeight: isLocked ? MainWindowMetrics.homeSize.height : .infinity
            )
            .background(WindowChromeBridge(isStreaming: isStreaming, isFullScreen: $isFullScreen))
    }
}

private struct WindowChromeBridge: NSViewRepresentable {
    let isStreaming: Bool
    @Binding var isFullScreen: Bool

    func makeNSView(context: Context) -> WindowChromeView {
        WindowChromeView()
    }

    func updateNSView(_ view: WindowChromeView, context: Context) {
        view.onFullScreenChange = { isFullScreen = $0 }
        view.isStreaming = isStreaming
    }
}

private final class WindowChromeView: NSView {
    var onFullScreenChange: ((Bool) -> Void)?
    var isStreaming = false {
        didSet { if oldValue != isStreaming { scheduleApply() } }
    }

    private var observers: [NSObjectProtocol] = []

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        removeObservers()
        guard let window else { return }
        MainWindow.adopt(window)
        let center = NotificationCenter.default
        observers = [
            center.addObserver(forName: NSWindow.willEnterFullScreenNotification, object: window, queue: .main) { [weak self] _ in
                self?.onFullScreenChange?(true)
            },
            // 进入全屏的动画期间断线时，等动画结束再退出
            center.addObserver(forName: NSWindow.didEnterFullScreenNotification, object: window, queue: .main) { [weak self] _ in
                self?.scheduleApply()
            },
            center.addObserver(forName: NSWindow.didExitFullScreenNotification, object: window, queue: .main) { [weak self] _ in
                self?.onFullScreenChange?(false)
                self?.scheduleApply()
                MainActor.assumeIsolated { MainWindow.leftFullScreen() }
            },
            center.addObserver(forName: NSWindow.willCloseNotification, object: window, queue: .main) { note in
                MainActor.assumeIsolated { (note.object as? NSWindow).map(MainWindow.closed) }
            },
        ]
        scheduleApply()
    }

    deinit { removeObservers() }

    private func removeObservers() {
        observers.forEach(NotificationCenter.default.removeObserver)
        observers = []
    }

    /// 等 SwiftUI 完成本轮布局后再调整窗口。
    private func scheduleApply() {
        DispatchQueue.main.async { [weak self] in self?.apply() }
    }

    private func apply() {
        guard let window else { return }
        if isStreaming {
            window.collectionBehavior.remove(.fullScreenNone)
            window.collectionBehavior.insert(.fullScreenPrimary)
        } else if window.styleMask.contains(.fullScreen) {
            window.toggleFullScreen(nil)
            return
        } else {
            window.collectionBehavior.remove(.fullScreenPrimary)
            window.collectionBehavior.insert(.fullScreenNone)
        }
        window.standardWindowButton(.zoomButton)?.isEnabled = isStreaming
    }
}
#endif
