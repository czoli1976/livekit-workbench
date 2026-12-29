package io.github.czoli1976.av2call

import android.content.Context
import android.os.Build
import android.os.PerformanceHintManager
import android.util.Log
import java.io.File

/**
 * Wraps Android 12+ (API 31+) PerformanceHintManager (ADPF) to request CPU
 * uclamp.min boosts for WebRTC's VideoEncoderQueue and SVT-AV2 worker threads
 * (which inherit comm = "VideoEncoderQue").
 *
 * Gracefully no-ops on devices whose PowerHAL does not support ADPF
 * (createHintSession returns null).
 */
class PerformanceHintController(private val context: Context) {
    private var session: PerformanceHintManager.Session? = null
    private var activeTids: IntArray = IntArray(0)
    private var activeTargetNs: Long = 0L
    private var halUnsupported: Boolean = false

    fun update(active: Boolean, targetFps: Int, encodeMs: Double) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S || halUnsupported) return
        if (!active) {
            close()
            return
        }

        val tids = findEncoderTids()
        if (tids.isEmpty()) return

        val targetNs = (1_000_000_000L / targetFps.coerceIn(15, 60)).coerceAtLeast(1_000_000L)
        val mgr = context.getSystemService(PerformanceHintManager::class.java) ?: run {
            halUnsupported = true
            return
        }

        val cur = session
        if (cur == null) {
            val created = runCatching { mgr.createHintSession(tids, targetNs) }.getOrNull()
            if (created == null) {
                halUnsupported = true
                Log.i(TAG, "ADPF PerformanceHintManager unavailable on this device (HAL returned null)")
                return
            }
            session = created
            activeTids = tids
            activeTargetNs = targetNs
            Log.i(TAG, "ADPF session started for ${tids.size} VideoEncoderQue threads (target=${targetNs / 1_000_000}ms)")
        } else {
            if (!activeTids.contentEquals(tids)) {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                    runCatching { cur.setThreads(tids) }
                    activeTids = tids
                } else {
                    cur.close()
                    session = runCatching { mgr.createHintSession(tids, targetNs) }.getOrNull()
                    activeTids = if (session != null) tids else IntArray(0)
                }
            }
            if (activeTargetNs != targetNs) {
                runCatching { session?.updateTargetWorkDuration(targetNs) }
                activeTargetNs = targetNs
            }
        }

        if (encodeMs > 0.0) {
            val actualNs = (encodeMs * 1_000_000.0).toLong().coerceAtLeast(1_000_000L)
            runCatching { session?.reportActualWorkDuration(actualNs) }
        }
    }

    fun close() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            runCatching { session?.close() }
        }
        session = null
        activeTids = IntArray(0)
        activeTargetNs = 0L
    }

    private fun findEncoderTids(): IntArray {
        val dir = File("/proc/self/task")
        val entries = dir.listFiles() ?: return IntArray(0)
        val tids = ArrayList<Int>(entries.size)
        for (entry in entries) {
            val tid = entry.name.toIntOrNull() ?: continue
            val comm = runCatching { File(entry, "comm").readText().trim() }.getOrNull() ?: continue
            if (comm == "VideoEncoderQue") {
                tids.add(tid)
            }
        }
        tids.sort()
        return tids.toIntArray()
    }

    companion object {
        private const val TAG = "av2call"
    }
}
