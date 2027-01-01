import RcsAppleCore
import SwiftUI

#if os(macOS)
import AppKit
#endif

@main
struct RcsApp: App {
    @StateObject private var clientController = RcsClientController()
    @StateObject private var appStore = RcsAppStore()
    #if os(macOS)
    @StateObject private var hostController = RcsHostController()
    @NSApplicationDelegateAdaptor(MacAppDelegate.self) private var appDelegate
    @Environment(\.openWindow) private var openWindow
    #endif

    init() {
        #if os(macOS)
        // Ensure foreground window activation when launched via `swift run RcsApp`.
        DispatchQueue.main.async {
            if NSApp.activationPolicy() == .prohibited {
                NSApp.setActivationPolicy(.regular)
            }
            if !MainWindow.startHidden { NSApp.activate(ignoringOtherApps: true) }
        }
        #endif
    }

    var body: some Scene {
        WindowGroup("RCS 远程", id: "main") {
            #if os(macOS)
            ContentView(client: clientController, store: appStore, host: hostController)
                .onAppear {
                    MainWindow.reopen = { openWindow(id: "main") }
                    MainWindow.endSession = { [client = clientController] in
                        if client.state != .disconnected { client.disconnect() }
                    }
                }
            #else
            ContentView(client: clientController, store: appStore)
            #endif
        }
        #if os(macOS)
        .defaultSize(MainWindowMetrics.homeSize)
        // 窗口能否缩放由内容决定：主界面固定尺寸，串流画面可自由缩放和全屏。
        .windowResizability(.contentSize)
        // There is one window; a second one would share the same session.
        .commands { CommandGroup(replacing: .newItem) {} }
        #endif

        #if os(macOS)
        MenuBarExtra("RCS", systemImage: "display") { MenuBarMenu(host: hostController) }
        #endif
    }
}
