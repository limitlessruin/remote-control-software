import RcsAppleCore
import SwiftUI

#if os(macOS)
private enum MacAppTab: String, CaseIterable, Identifiable {
    case client = "Client"
    case host = "macOS Host"

    var id: String { rawValue }
}
#endif

struct ContentView: View {
    @ObservedObject var client: RcsClientController
    #if os(macOS)
    @ObservedObject var host: RcsHostController
    @State private var selectedTab: MacAppTab = .client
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
            VStack(spacing: 0) {
                HStack {
                    Label("RCS — Remote Control Software", systemImage: "display.2")
                        .font(.headline)
                    Spacer()
                    Picker("Mode", selection: $selectedTab) {
                        ForEach(MacAppTab.allCases) { tab in
                            Text(tab.rawValue).tag(tab)
                        }
                    }
                    .pickerStyle(.segmented)
                    .frame(width: 240)
                }
                .padding(.horizontal, 20)
                .padding(.vertical, 12)
                .background(.bar)

                Divider()

                switch selectedTab {
                case .client:
                    ConnectionView(client: client)
                case .host:
                    MacHostView(host: host)
                }
            }
            #else
            NavigationStack {
                ConnectionView(client: client)
                    .navigationTitle("RCS Client")
            }
            #endif
        }
    }
}
