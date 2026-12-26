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
    #endif

    init() {
        #if os(macOS)
        // Ensure foreground window activation when launched via `swift run RcsApp`.
        DispatchQueue.main.async {
            if NSApp.activationPolicy() == .prohibited {
                NSApp.setActivationPolicy(.regular)
            }
            NSApp.activate(ignoringOtherApps: true)
        }
        #endif
    }

    var body: some Scene {
        WindowGroup("RCS 远程") {
            #if os(macOS)
            ContentView(client: clientController, store: appStore, host: hostController)
            #else
            ContentView(client: clientController, store: appStore)
            #endif
        }
        #if os(macOS)
        .defaultSize(MainWindowMetrics.homeSize)
        // 窗口能否缩放由内容决定：主界面固定尺寸，串流画面可自由缩放和全屏。
        .windowResizability(.contentSize)
        #endif
    }
}
