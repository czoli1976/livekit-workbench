import AVFoundation
import Foundation

/// iOS performance functions that a call can use. Each is off until the user turns it on.
enum PerformanceFunction: String, CaseIterable, Identifiable {
    case urgentThreads
    case heatReading
    case cameraPressure
    case lowPowerMode

    var id: String { rawValue }

    var label: String {
        switch self {
        case .urgentThreads: return "Urgent codec threads"
        case .heatReading: return "Heat reading"
        case .cameraPressure: return "Camera pressure reading"
        case .lowPowerMode: return "Low Power Mode reading"
        }
    }

    var note: String {
        switch self {
        case .urgentThreads: return "Tells iOS that AV2 decoding is urgent, and encoding just below it"
        case .heatReading, .cameraPressure, .lowPowerMode: return "Only written to the log"
        }
    }

    /// Why this device does not have the function, or nil if it does. iOS 16, the oldest
    /// version the app runs on, has them all, so only the hardware can be missing.
    var whyNot: String? {
        switch self {
        case .urgentThreads, .heatReading, .lowPowerMode: return nil
        case .cameraPressure:
            return AVCaptureDevice.default(for: .video) == nil ? "This device has no camera" : nil
        }
    }

    static var available: Set<PerformanceFunction> { Set(allCases.filter { $0.whyNot == nil }) }
}

extension CallSettings {
    /// For the log at the start of a call, to compare calls with and without a function.
    var performanceSummary: String {
        let functions = PerformanceFunction.allCases.map { "\($0.label) \(performance.contains($0) ? "on" : "off")" }
        return (functions + ["Half the frames when hot \(easeWhenHot ? "on" : "off")"]).joined(separator: ", ")
    }
}
