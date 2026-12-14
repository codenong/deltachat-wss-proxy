import SwiftUI

@main
struct WsBridgeApp: App {
    @Environment(\.scenePhase) private var scenePhase
    private let controller = BridgeController.shared

    var body: some Scene {
        WindowGroup {
            ContentView()
        }
        .onChange(of: scenePhase) { phase in
            // Make sure the silent player is still running after returning from the background.
            if phase == .active { controller.ensureKeepAlive() }
        }
    }
}
