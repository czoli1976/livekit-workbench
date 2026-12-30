import Darwin
import Foundation

final class SystemMetricsMonitor {
    func sample() -> SystemMetrics {
        let oneCorePct = readAppCpuPercent()
        let cores = max(1, ProcessInfo.processInfo.processorCount)
        let devicePct = oneCorePct / Double(cores)
        return SystemMetrics(
            appCpuOneCorePct: oneCorePct,
            appCpuDevicePct: devicePct,
            cores: cores,
            thermalLabel: thermalStateLabel(ProcessInfo.processInfo.thermalState)
        )
    }

    private func thermalStateLabel(_ state: ProcessInfo.ThermalState) -> String {
        switch state {
        case .nominal: return "Nominal"
        case .fair: return "Fair"
        case .serious: return "Serious"
        case .critical: return "Critical"
        @unknown default: return "Unknown"
        }
    }

    private func readAppCpuPercent() -> Double {
        var threadList: thread_act_array_t?
        var threadCount: mach_msg_type_number_t = 0
        let kr = task_threads(mach_task_self_, &threadList, &threadCount)
        guard kr == KERN_SUCCESS, let threads = threadList else { return 0 }
        defer {
            for idx in 0..<Int(threadCount) {
                mach_port_deallocate(mach_task_self_, threads[idx])
            }
            let size = vm_size_t(threadCount) * vm_size_t(MemoryLayout<thread_t>.stride)
            vm_deallocate(mach_task_self_, vm_address_t(bitPattern: threads), size)
        }

        var totalPct = 0.0
        for idx in 0..<Int(threadCount) {
            var info = thread_basic_info()
            var count = mach_msg_type_number_t(MemoryLayout<thread_basic_info>.size / MemoryLayout<integer_t>.size)
            let infoKr = withUnsafeMutablePointer(to: &info) { ptr in
                ptr.withMemoryRebound(to: integer_t.self, capacity: Int(count)) { intPtr in
                    thread_info(threads[idx], thread_flavor_t(THREAD_BASIC_INFO), intPtr, &count)
                }
            }
            if infoKr == KERN_SUCCESS && (info.flags & TH_FLAGS_IDLE) == 0 {
                totalPct += (Double(info.cpu_usage) / Double(TH_USAGE_SCALE)) * 100.0
            }
        }
        return totalPct
    }
}
