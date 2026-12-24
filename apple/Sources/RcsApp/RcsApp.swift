import RcsAppleCore
import SwiftUI

#if os(macOS)
import AppKit
#endif

@main
struct RcsApp: App {
    @StateObject private var clientController = RcsClientController()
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
        WindowGroup {
            #if os(macOS)
            ContentView(client: clientController, host: hostController)
                .frame(minWidth: 900, minHeight: 580)
            #else
            ContentView(client: clientController)
            #endif
        }
        #if os(macOS)
        .defaultSize(width: 1180, height: 740)
        #endif
    }
}
