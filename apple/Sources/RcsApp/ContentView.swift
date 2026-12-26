import RcsAppleCore
import RcsFFI
import SwiftUI

struct ContentView: View {
    @ObservedObject var client: RcsClientController
    @ObservedObject var store: RcsAppStore
    #if os(macOS)
    @ObservedObject var host: RcsHostController
    @State private var isFullScreen = false

    private var isStreaming: Bool {
        if case .connected = client.state { return true }
        return false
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
        if case let .connected(info) = client.state {
            StreamSessionView(client: client, sessionInfo: info)
                #if os(iOS)
                .ignoresSafeArea()
                .statusBarHidden(true)
                #endif
        } else {
            #if os(macOS)
            RcsWebUIView(client: client, store: store, host: host)
                .background(Color(red: 223 / 255, green: 229 / 255, blue: 245 / 255))
                .preferredColorScheme(.light)
            #else
            RcsWebUIView(client: client, store: store)
                .ignoresSafeArea()
                .preferredColorScheme(.light)
            #endif
        }
    }
}
