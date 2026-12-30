import Foundation

/// Runs the performance functions that were on when the call started. A change in the
/// menu counts from the next call. With everything off it only writes one log line.
@MainActor
final class PerformanceMonitor {
    private let camera: CameraManager
    private var observers: [NSObjectProtocol] = []
    private var easeWhenHot = false
    private var phoneHot = false

    init(camera: CameraManager) {
        self.camera = camera
    }

    func start(_ settings: CallSettings) {
        stop()
        log("Performance functions in this call: \(settings.performanceSummary)")
        easeWhenHot = settings.easeWhenHot
        if easeWhenHot || settings.performance.contains(.heatReading) {
            observe(ProcessInfo.thermalStateDidChangeNotification) { $0.readHeat() }
        }
    }

    func stop() {
        observers.forEach(NotificationCenter.default.removeObserver)
        observers = []
        easeWhenHot = false
        phoneHot = false
        camera.setHalfRate(false)
    }

    /// Reads now, and again each time iOS says that the value changed.
    private func observe(_ name: Notification.Name, read: @escaping @MainActor (PerformanceMonitor) -> Void) {
        read(self)
        observers.append(NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
            Task { @MainActor in
                // A change that was on its way when the call ended does not count
                guard let self, !self.observers.isEmpty else { return }
                read(self)
            }
        })
    }

    private func readHeat() {
        let state = ProcessInfo.processInfo.thermalState
        log("Heat: \(state.label)")
        phoneHot = state == .serious || state == .critical
        updateHalfRate()
    }

    private func updateHalfRate() {
        guard easeWhenHot else { return }
        camera.setHalfRate(phoneHot)
    }

    private func log(_ message: String) {
        fputs("[av2call] \(message)\n", stderr)
    }
}
