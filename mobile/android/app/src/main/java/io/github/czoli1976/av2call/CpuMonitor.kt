package io.github.czoli1976.av2call

import android.content.Context
import android.os.Build
import android.os.PowerManager
import android.os.Process
import android.os.SystemClock

data class SystemMetrics(
    val appCpuOneCorePct: Double = 0.0,
    val appCpuDevicePct: Double = 0.0,
    val cores: Int = Runtime.getRuntime().availableProcessors().coerceAtLeast(1),
    val thermalLabel: String = "n/a",
)

/** Measures our own process CPU % via Process.getElapsedCpuTime() and thermal status. */
class CpuMonitor(context: Context) {
    private val powerManager = context.getSystemService(Context.POWER_SERVICE) as? PowerManager
    private val cores = Runtime.getRuntime().availableProcessors().coerceAtLeast(1)
    private var prevCpuMs = Process.getElapsedCpuTime()
    private var prevWallMs = SystemClock.elapsedRealtime()

    fun sample(): SystemMetrics {
        val nowCpu = Process.getElapsedCpuTime()
        val nowWall = SystemClock.elapsedRealtime()
        val dtWall = (nowWall - prevWallMs).coerceAtLeast(1L)
        val dtCpu = (nowCpu - prevCpuMs).coerceAtLeast(0L)
        prevCpuMs = nowCpu
        prevWallMs = nowWall

        val oneCorePct = dtCpu.toDouble() * 100.0 / dtWall.toDouble()
        val devicePct = oneCorePct / cores.toDouble()

        val thermal = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && powerManager != null) {
            when (powerManager.currentThermalStatus) {
                PowerManager.THERMAL_STATUS_NONE -> "None"
                PowerManager.THERMAL_STATUS_LIGHT -> "Light"
                PowerManager.THERMAL_STATUS_MODERATE -> "Moderate"
                PowerManager.THERMAL_STATUS_SEVERE -> "Severe"
                PowerManager.THERMAL_STATUS_CRITICAL -> "Critical"
                PowerManager.THERMAL_STATUS_EMERGENCY -> "Emergency"
                PowerManager.THERMAL_STATUS_SHUTDOWN -> "Shutdown"
                else -> "Unknown"
            }
        } else {
            "n/a"
        }

        return SystemMetrics(
            appCpuOneCorePct = oneCorePct,
            appCpuDevicePct = devicePct,
            cores = cores,
            thermalLabel = thermal,
        )
    }
}
