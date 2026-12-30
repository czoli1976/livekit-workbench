package io.github.czoli1976.av2call

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Binder
import android.os.Build
import android.os.IBinder

/**
 * Dedicated `mediaProjection` foreground service required on Android 14+ (API 34+)
 * before calling `MediaProjectionManager.getMediaProjection`.
 *
 * Uses `START_NOT_STICKY` and stops itself cleanly if `startForeground` fails so
 * system restarts after process death never crash-loop without a fresh consent token.
 */
class ScreenSharingService : Service() {
    private val binder: IBinder = LocalBinder()

    override fun onBind(intent: Intent?): IBinder = binder

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        ensureNotificationChannel(this)
        val ok = runCatching {
            val notification = buildNotification()
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                startForeground(
                    NOTIFICATION_ID,
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION,
                )
            } else {
                startForeground(NOTIFICATION_ID, notification)
            }
        }.isSuccess
        if (!ok) {
            stopSelf()
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        stopForeground(STOP_FOREGROUND_REMOVE)
        super.onDestroy()
    }

    private fun buildNotification(): Notification {
        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            Notification.Builder(this, CHANNEL_ID)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this)
        }
        return builder
            .setContentTitle("AV2 Call — Screen sharing")
            .setContentText("Sharing your screen with the call")
            .setSmallIcon(android.R.drawable.ic_menu_share)
            .setOngoing(true)
            .build()
    }

    class LocalBinder : Binder()

    companion object {
        const val NOTIFICATION_ID = 4202
        const val CHANNEL_ID = "av2call_screen_share"

        fun intent(context: Context): Intent = Intent(context, ScreenSharingService::class.java)

        fun ensureNotificationChannel(context: Context) {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                val nm = context.getSystemService(NotificationManager::class.java) ?: return
                if (nm.getNotificationChannel(CHANNEL_ID) == null) {
                    val ch = NotificationChannel(
                        CHANNEL_ID,
                        "Screen sharing",
                        NotificationManager.IMPORTANCE_LOW,
                    )
                    nm.createNotificationChannel(ch)
                }
            }
        }
    }
}
