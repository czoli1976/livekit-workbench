package io.github.czoli1976.av2call

import android.content.Context
import android.net.wifi.WifiManager
import android.os.Build
import android.util.Log

/**
 * Asks Android to run Wi-Fi with low latency during a call, which can use more battery. Android
 * does so only on Wi-Fi, with the screen on and the app in front.
 */
class LowLatencyWifi(private val context: Context) {
    private var lock: WifiManager.WifiLock? = null

    fun start() {
        if (lock != null) return
        whyNot(context)?.let { return off(it) }
        val wifi = context.applicationContext.getSystemService(WifiManager::class.java)
        runCatching {
            wifi.createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, TAG).apply {
                setReferenceCounted(false)
                acquire()
            }
        }.onSuccess {
            lock = it
            Log.i(TAG, "Low-latency Wi-Fi: requested")
        }.onFailure { off("the request failed ($it)") }
    }

    fun stop() {
        val held = lock ?: return
        lock = null
        runCatching { held.release() }
        Log.i(TAG, "Low-latency Wi-Fi: released")
    }

    private fun off(why: String) {
        Log.i(TAG, "Low-latency Wi-Fi off: $why")
    }

    companion object {
        private const val TAG = "av2call"

        fun whyNot(context: Context): String? = when {
            Build.VERSION.SDK_INT < Build.VERSION_CODES.Q -> "Needs Android 10"
            context.applicationContext.getSystemService(WifiManager::class.java) == null ->
                "This phone has no Wi-Fi"
            else -> null
        }
    }
}
