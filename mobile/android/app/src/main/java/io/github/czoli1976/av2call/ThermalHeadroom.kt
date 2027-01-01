package io.github.czoli1976.av2call

import android.content.Context
import android.os.Build
import android.os.PowerManager
import android.os.SystemClock
import android.util.Log

/**
 * How close the phone is to slowing down because of heat: 1.0 is where Android throttles
 * severely. One for the whole process, as Android answers NaN to calls less than about 10
 * seconds apart.
 */
object ThermalHeadroom {
    const val READ_EVERY_MS = 10_000L

    /** Google's guide for this API: about 0.95 can be moderate throttling, 0.85 light. */
    private const val HOT = 0.95f
    private const val COOL = 0.85f
    private const val FORECAST_SECONDS = 10
    private const val TAG = "av2call"

    private var supported: Boolean? = null
    private var whyOff: String? = null
    private var readAtMs = 0L
    private var hot = false

    /** Reads and logs the value. True from when the phone gets hot until it has cooled down. */
    @Synchronized
    fun isHot(context: Context): Boolean {
        if (supported == false) return false
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return off("Needs Android 11")
        val now = SystemClock.elapsedRealtime()
        // Android answers NaN to calls less than about 10 seconds apart, also on the first gap.
        if (readAtMs != 0L && now - readAtMs < READ_EVERY_MS) return hot
        readAtMs = now
        val power = context.getSystemService(PowerManager::class.java)
            ?: return off("Android has no power service")
        val value = power.getThermalHeadroom(FORECAST_SECONDS)
        val status = power.currentThermalStatus
        if (value.isNaN()) {
            // NaN is also a gap: the HAL may not be ready, or it may have just reconnected.
            // Keep asking. Below Android 11, and a missing power service, stay off for good.
            if (supported != true) whyOff = "This phone does not give it"
            hot = hot || status >= PowerManager.THERMAL_STATUS_MODERATE
            Log.i(
                TAG,
                "Thermal headroom: no value now, status $status${if (hot) ", hot" else ""}",
            )
            return hot
        }
        supported = true
        whyOff = null
        hot = value >= (if (hot) COOL else HOT) || status >= PowerManager.THERMAL_STATUS_MODERATE
        Log.i(
            TAG,
            "Thermal headroom: %.2f of 1.00 in %d s, status %d%s".format(
                value, FORECAST_SECONDS, status, if (hot) ", hot" else "",
            ),
        )
        return hot
    }

    /** Reads the value if nothing did yet, as a later answer can still succeed. */
    @Synchronized
    fun whyNot(context: Context): String? {
        if (supported != true) isHot(context)
        return whyOff
    }

    private fun off(why: String): Boolean {
        supported = false
        whyOff = why
        Log.i(TAG, "Thermal headroom off: $why")
        return false
    }
}
