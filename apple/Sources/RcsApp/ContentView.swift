import RcsAppleCore
import RcsFFI
import SwiftUI

struct ContentView: View {
    @ObservedObject var client: RcsClientController
    @ObservedObject var store: RcsAppStore
    #if os(macOS)
    @ObservedObject var host: RcsHostController
    #endif

    var body: some View {
        if case let .connected(info) = client.state {
            StreamSessionView(client: client, sessionInfo: info)
                #if os(iOS)
                .ignoresSafeArea()
                .statusBarHidden(true)
                #endif
        } else {
            #if os(macOS)
            RcsWebUIView(client: client, store: store, host: host)
                .background(Color.white)
                .preferredColorScheme(.light)
            #else
            RcsWebUIView(client: client, store: store)
                .ignoresSafeArea()
                .preferredColorScheme(.light)
            #endif
        }
    }
}
