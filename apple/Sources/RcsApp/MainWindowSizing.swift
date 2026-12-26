#if os(macOS)
import AppKit
import SwiftUI

enum MainWindowMetrics {
    /// 主界面固定尺寸，与 Windows 端 `HOME_WIDTH` / `HOME_HEIGHT` 保持一致。
    static let homeSize = CGSize(width: 1000, height: 640)
    static let streamMinSize = CGSize(width: 640, height: 400)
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
