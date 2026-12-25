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
                .frame(minWidth: 860, minHeight: 580)
            #else
            ContentView(client: clientController, store: appStore)
            #endif
        }
        #if os(macOS)
        .defaultSize(width: 1020, height: 680)
        #endif
    }
}
