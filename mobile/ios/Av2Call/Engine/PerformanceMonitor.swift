import AVFoundation
import Foundation

/// Runs the performance functions that were on when the call started. A change in the
/// menu counts from the next call. With everything off it only writes one log line.
@MainActor
final class PerformanceMonitor {
    private static let urgentThreadsVariable = "AV2CALL_URGENT_THREADS"

    private let camera: CameraManager
    private var observers: [NSObjectProtocol] = []
    private var easeWhenHot = false
    private var phoneHot = false
    private var cameraHot = false
    private var call = 0

    init(camera: CameraManager) {
        self.camera = camera
    }

    func start(_ settings: CallSettings) {
        stop()
        log("Performance functions in this call: \(settings.performanceSummary)")
        if settings.performance.contains(.urgentThreads) {
            // Read by the codecs' new threads, see scripts/ios-codec-threads.h
            setenv(Self.urgentThreadsVariable, "1", 1)
        }
        easeWhenHot = settings.easeWhenHot
        if easeWhenHot || settings.performance.contains(.heatReading) {
            observe(ProcessInfo.thermalStateDidChangeNotification) { $0.readHeat() }
        }
        if easeWhenHot || settings.performance.contains(.cameraPressure) {
            let call = call
            camera.setPressureHandler { [weak self] state in
                Task { @MainActor in
                    guard let self, self.call == call else { return }
                    self.readCameraPressure(state)
                }
            }
        }
        if settings.performance.contains(.lowPowerMode) {
            observe(.NSProcessInfoPowerStateDidChange) {
                $0.log("Low Power Mode: \(ProcessInfo.processInfo.isLowPowerModeEnabled ? "on, iOS slows the CPU and GPU" : "off")")
            }
        }
    }

    func stop() {
        observers.forEach(NotificationCenter.default.removeObserver)
        observers = []
        camera.setPressureHandler(nil)
        call += 1
        easeWhenHot = false
        phoneHot = false
        cameraHot = false
        camera.setHalfRate(false)
        unsetenv(Self.urgentThreadsVariable)
    }

    /// Reads now, and again each time iOS says that the value changed.
    private func observe(_ name: Notification.Name, read: @escaping @MainActor (PerformanceMonitor) -> Void) {
        read(self)
        let call = call
        observers.append(NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
            Task { @MainActor in
                // A change that was on its way when the call ended does not count
                guard let self, self.call == call else { return }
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

    private func readCameraPressure(_ state: AVCaptureDevice.SystemPressureState) {
        log("Camera pressure: \(state.level.rawValue), factors \(state.factors.rawValue)")
        // At shutdown the camera has already stopped by itself
        cameraHot = [.serious, .critical, .shutdown].contains(state.level)
        updateHalfRate()
    }

    private func updateHalfRate() {
        guard easeWhenHot else { return }
        camera.setHalfRate(phoneHot || cameraHot)
    }

    private func log(_ message: String) {
        fputs("[av2call] \(message)\n", stderr)
    }
}
