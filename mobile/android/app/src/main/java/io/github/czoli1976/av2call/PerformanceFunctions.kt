package io.github.czoli1976.av2call

import android.content.Context
import android.os.Build
import org.json.JSONObject

/** Android's performance functions that a call can use. Each is off until the user turns it on. */
enum class PerformanceFunction(val id: String, val label: String, val note: String) {
    FRAME_TIMES("frameTimes", "Frame times", "Tells Android how long each AV2 frame may take and took"),
    LOAD_HINT("loadHint", "Load hint", "Announces the load of a new encoder"),
    SPLIT_TIMES("splitTimes", "Separate CPU and GPU times", "Sends the frame time as CPU time"),
    LOW_LATENCY_WIFI("lowLatencyWifi", "Low-latency Wi-Fi", "Can use more battery"),
    HEAT_READING("heatReading", "Heat reading", "Only written to the log"),
    CPU_HEADROOM("cpuHeadroom", "CPU headroom", "Only written to the log"),
    ;

    /** These go through the session that the frame times open. */
    val needsFrameTimes get() = this == LOAD_HINT || this == SPLIT_TIMES
}

/** Turning off the frame times also turns off what needs them. */
fun Set<PerformanceFunction>.with(function: PerformanceFunction, on: Boolean): Set<PerformanceFunction> = when {
    on -> this + function
    function == PerformanceFunction.FRAME_TIMES -> filterNot { it == function || it.needsFrameTimes }.toSet()
    else -> this - function
}

/** Why the phone does not have a function, by function. Those it has are not in [reasons]. */
class PerformanceSupport(private val reasons: Map<PerformanceFunction, String>) {
    val available = PerformanceFunction.entries.filterNot { it in reasons }.toSet()

    fun whyNot(function: PerformanceFunction): String? = reasons[function]

    companion object {
        /** Asks system services, so not for the main thread. */
        fun read(context: Context): PerformanceSupport {
            val native = runCatching { JSONObject(Native.performanceHintSupport()) }.getOrDefault(JSONObject())
            return PerformanceSupport(
                PerformanceFunction.entries.mapNotNull { function ->
                    val why = when (function) {
                        PerformanceFunction.LOW_LATENCY_WIFI -> LowLatencyWifi.whyNot(context)
                        PerformanceFunction.HEAT_READING -> ThermalHeadroom.whyNot(context)
                        PerformanceFunction.CPU_HEADROOM -> CpuHeadroom.whyNot(context)
                        else -> native.optString(function.id).ifEmpty { null }
                    }
                    why?.let {
                        val version = "; this phone has Android ${Build.VERSION.RELEASE}"
                        function to if (it.startsWith("Needs Android")) it + version else it
                    }
                }.toMap(),
            )
        }
    }
}

/** For the log at the start of a call, to compare calls with and without a function. */
fun CallSettings.performanceSummary(): String =
    PerformanceFunction.entries.joinToString { "${it.label} ${if (it in performance) "on" else "off"}" } +
        ", Half the frames when hot ${if (easeWhenHot) "on" else "off"}"
