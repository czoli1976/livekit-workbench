package io.github.czoli1976.av2call

import android.content.Context
import android.os.Build
import android.os.health.SystemHealthManager
import android.util.Log

/**
 * How much more CPU time Android could give this app: 100 is all of it, 0 is none. Only logged,
 * to see whether a call has room for more quality.
 */
object CpuHeadroom {
    private const val TAG = "av2call"

    private var whyOff: String? = null

    /** Can take over a millisecond, so not for the main thread. */
    @Synchronized
    fun log(context: Context) {
        if (whyOff != null) return
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.BAKLAVA) {
            return turnOff("Needs Android 16")
        }
        val health = context.getSystemService(SystemHealthManager::class.java)
            ?: return turnOff("Android has no system health service")
        try {
            val value = health.getCpuHeadroom(null)
            Log.i(TAG, if (value.isNaN()) "CPU headroom: no value now" else "CPU headroom: %.0f of 100".format(value))
        } catch (_: UnsupportedOperationException) {
            turnOff("This phone does not give it")
        } catch (e: RuntimeException) {
            turnOff("the request failed ($e)")
        }
    }

    /** Asks for the value, as only the answer tells. */
    @Synchronized
    fun whyNot(context: Context): String? {
        log(context)
        return whyOff
    }

    private fun turnOff(why: String) {
        whyOff = why
        Log.i(TAG, "CPU headroom off: $why")
    }
}
