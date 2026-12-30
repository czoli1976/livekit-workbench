import AVFoundation
import Foundation

/// iOS performance functions that a call can use. Each is off until the user turns it on.
enum PerformanceFunction: String, CaseIterable, Identifiable {
    case heatReading

    var id: String { rawValue }

    var label: String {
        switch self {
        case .heatReading: return "Heat reading"
        }
    }

    var note: String {
        switch self {
        case .heatReading: return "Only written to the log"
        }
    }

    /// Why this device does not have the function, or nil if it does. iOS 16, the oldest
    /// version the app runs on, has them all, so only the hardware can be missing.
    var whyNot: String? {
        switch self {
        case .heatReading: return nil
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
