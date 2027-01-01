import SwiftUI

@main
struct Av2CallApp: App {
    @StateObject private var controller = CallController()
    @Environment(\.scenePhase) private var scenePhase

    var body: some Scene {
        WindowGroup {
            Group {
                switch controller.screen {
                case .home:
                    HomeView(controller: controller)
                case .preview:
                    PreviewView(controller: controller)
                case .call:
                    CallView(controller: controller)
                }
            }
            .preferredColorScheme(.dark)
            .sheet(isPresented: $controller.showSettings) {
                SettingsSheetView(controller: controller)
            }
            .onOpenURL { url in
                controller.handleDeepLink(url)
            }
            .onChange(of: scenePhase) { newPhase in
                controller.handleScenePhase(newPhase)
            }
            .onReceive(NotificationCenter.default.publisher(for: UIDevice.orientationDidChangeNotification)) { _ in
                controller.handleOrientationChange()
            }
        }
    }
}
