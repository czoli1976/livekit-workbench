package io.github.czoli1976.av2call

import android.app.Activity
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.graphics.PixelFormat
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.ImageReader
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.Looper
import android.os.SystemClock
import android.util.DisplayMetrics
import android.view.WindowManager
import androidx.core.content.ContextCompat
import java.nio.ByteBuffer
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.math.max
import kotlin.math.roundToInt

enum class ScreenShareState { IDLE, STARTING, SHARING, STOPPING }

/**
 * In-process Android `MediaProjection` + `VirtualDisplay` + `ImageReader` screen share
 * controller hardened for Android 14–17:
 * - Starts & binds `ScreenSharingService` (`mediaProjection` FGS) before `getMediaProjection`.
 * - Handles null or `SecurityException` stale tokens cleanly (returns to `IDLE`).
 * - Registers `MediaProjection.Callback.onStop()` (status-bar Stop chip) and
 *   `onCapturedContentResize` (Android 14+ single-app window resize).
 * - Caps dimensions to ≤ 1280 px longest edge (16-aligned) and keeps a 250 ms static-frame
 *   heartbeat so static content keeps remote decoders & WebRTC keyframes alive.
 */
class ScreenShareController(private val context: Context) {
    private val appContext = context.applicationContext
    private val mainHandler = Handler(Looper.getMainLooper())
    private val projectionManager: MediaProjectionManager? =
        ContextCompat.getSystemService(appContext, MediaProjectionManager::class.java)

    private var state: ScreenShareState = ScreenShareState.IDLE
    private var serviceConnection: ServiceConnection? = null
    private var mediaProjection: MediaProjection? = null
    private var virtualDisplay: VirtualDisplay? = null
    private var imageReader: ImageReader? = null
    private var captureThread: HandlerThread? = null
    private var captureHandler: Handler? = null

    private var captureWidth: Int = 0
    private var captureHeight: Int = 0
    private var captureDpi: Int = DisplayMetrics.DENSITY_DEFAULT

    private val frameLock = Any()
    private var lastFrameBuf: ByteBuffer? = null
    private var lastFrameStride: Int = 0
    private var lastFrameW: Int = 0
    private var lastFrameH: Int = 0
    private var lastPushMs: Long = 0L

    private var onStateChanged: ((ScreenShareState) -> Unit)? = null
    private var stopLatch: CountDownLatch? = null

    private val heartbeatRunnable = object : Runnable {
        override fun run() {
            val h = captureHandler ?: return
            synchronized(frameLock) {
                val buf = lastFrameBuf
                if (state == ScreenShareState.SHARING && buf != null && lastFrameW >= 2 && lastFrameH >= 2) {
                    val nowMs = SystemClock.elapsedRealtime()
                    if (nowMs - lastPushMs >= HEARTBEAT_MS) {
                        buf.rewind()
                        Native.pushScreenRgbaFrame(
                            width = lastFrameW,
                            height = lastFrameH,
                            rgbaBuf = buf,
                            rowStride = lastFrameStride,
                            timestampUs = SystemClock.elapsedRealtimeNanos() / 1000L,
                        )
                        lastPushMs = nowMs
                    }
                }
            }
            if (state == ScreenShareState.SHARING) {
                h.postDelayed(this, HEARTBEAT_MS)
            }
        }
    }

    fun createConsentIntent(): Intent? = projectionManager?.createScreenCaptureIntent()

    fun currentState(): ScreenShareState = state

    fun setStateListener(listener: ((ScreenShareState) -> Unit)?) {
        onStateChanged = listener
    }

    private fun updateState(next: ScreenShareState) {
        state = next
        mainHandler.post { onStateChanged?.invoke(next) }
    }

    fun start(
        resultCode: Int,
        data: Intent,
        onStateChanged: (ScreenShareState) -> Unit,
    ) {
        this.onStateChanged = onStateChanged
        if (resultCode != Activity.RESULT_OK || projectionManager == null) {
            updateState(ScreenShareState.IDLE)
            return
        }
        if (state != ScreenShareState.IDLE) {
            stop()
        }
        if (state != ScreenShareState.IDLE) {
            updateState(ScreenShareState.IDLE)
            return
        }
        updateState(ScreenShareState.STARTING)

        val svcIntent = ScreenSharingService.intent(appContext)
        ScreenSharingService.ensureNotificationChannel(appContext)
        runCatching {
            ContextCompat.startForegroundService(appContext, svcIntent)
        }.onFailure {
            updateState(ScreenShareState.IDLE)
            return
        }

        val conn = object : ServiceConnection {
            override fun onServiceConnected(name: ComponentName?, service: IBinder?) {
                if (state != ScreenShareState.STARTING) return
                val mp = runCatching {
                    projectionManager.getMediaProjection(resultCode, data)
                }.getOrNull()
                if (mp == null) {
                    stop()
                    return
                }
                beginCapture(mp)
            }

            override fun onServiceDisconnected(name: ComponentName?) {
                stop()
            }
        }
        serviceConnection = conn
        val bound = runCatching {
            appContext.bindService(svcIntent, conn, Context.BIND_AUTO_CREATE)
        }.getOrDefault(false)
        if (!bound) {
            serviceConnection = null
            stop()
        }
    }

    private fun beginCapture(mp: MediaProjection) {
        mediaProjection = mp
        val thread = HandlerThread("av2call-screenshare").also { it.start() }
        captureThread = thread
        val handler = Handler(thread.looper)
        captureHandler = handler

        val (rawW, rawH, dpi) = displaySizeAndDpi()
        val (w, h) = capAndAlign(rawW, rawH)
        captureDpi = dpi

        mp.registerCallback(
            object : MediaProjection.Callback() {
                override fun onStop() {
                    mainHandler.post { stop() }
                }

                override fun onCapturedContentResize(width: Int, height: Int) {
                    val (nw, nh) = capAndAlign(width, height)
                    if (nw != captureWidth || nh != captureHeight) {
                        handler.post { recreateReaderAndResize(nw, nh) }
                    }
                }
            },
            handler,
        )

        Native.startScreenShare(w, h, TARGET_FPS)
        updateState(ScreenShareState.SHARING)

        handler.post {
            setupVirtualDisplay(mp, w, h, dpi, handler)
            handler.postDelayed(heartbeatRunnable, HEARTBEAT_MS)
        }
    }

    private fun setupVirtualDisplay(
        mp: MediaProjection,
        w: Int,
        h: Int,
        dpi: Int,
        handler: Handler,
    ) {
        captureWidth = w
        captureHeight = h
        val reader = ImageReader.newInstance(w, h, PixelFormat.RGBA_8888, 2)
        reader.setOnImageAvailableListener({ r -> onFrameAvailable(r) }, handler)
        imageReader = reader
        virtualDisplay = runCatching {
            mp.createVirtualDisplay(
                "Av2CallScreenShare",
                w,
                h,
                dpi,
                DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
                reader.surface,
                null,
                handler,
            )
        }.getOrNull()
        if (virtualDisplay == null) {
            mainHandler.post { stop() }
        }
    }

    private fun recreateReaderAndResize(w: Int, h: Int) {
        val vd = virtualDisplay ?: return
        val handler = captureHandler ?: return
        val oldReader = imageReader
        captureWidth = w
        captureHeight = h
        val nextReader = ImageReader.newInstance(w, h, PixelFormat.RGBA_8888, 2)
        nextReader.setOnImageAvailableListener({ r -> onFrameAvailable(r) }, handler)
        imageReader = nextReader
        runCatching {
            vd.resize(w, h, captureDpi)
            vd.surface = nextReader.surface
        }
        oldReader?.setOnImageAvailableListener(null, null)
        oldReader?.close()
    }

    private fun onFrameAvailable(reader: ImageReader) {
        val image = runCatching { reader.acquireLatestImage() }.getOrNull() ?: return
        try {
            if (state != ScreenShareState.SHARING) return
            val plane = image.planes.firstOrNull() ?: return
            val buf = plane.buffer
            val rowStride = plane.rowStride
            val w = image.width
            val h = image.height
            if (w < 2 || h < 2 || rowStride < w * 4) return

            val tsUs = SystemClock.elapsedRealtimeNanos() / 1000L
            buf.rewind()
            Native.pushScreenRgbaFrame(
                width = w,
                height = h,
                rgbaBuf = buf,
                rowStride = rowStride,
                timestampUs = tsUs,
            )

            // Snapshot into a single reusable direct ByteBuffer for static-frame heartbeats.
            val needed = rowStride * h
            synchronized(frameLock) {
                val snap = if (lastFrameBuf != null && lastFrameBuf!!.capacity() >= needed) {
                    lastFrameBuf!!
                } else {
                    ByteBuffer.allocateDirect(needed).also { lastFrameBuf = it }
                }
                buf.rewind()
                val dup = buf.duplicate()
                if (dup.remaining() >= needed) {
                    dup.limit(needed)
                    snap.clear()
                    snap.put(dup)
                    snap.flip()
                    lastFrameStride = rowStride
                    lastFrameW = w
                    lastFrameH = h
                    lastPushMs = SystemClock.elapsedRealtime()
                }
            }
        } catch (_: RuntimeException) {
            // Reader closure invalidates acquired images; drop this frame.
        } finally {
            runCatching { image.close() }
        }
    }

    fun stop() {
        val latch: CountDownLatch
        val waitForCapture: Boolean
        synchronized(this) {
            if (state == ScreenShareState.IDLE) return
            if (state == ScreenShareState.STOPPING) {
                latch = stopLatch ?: return
                waitForCapture = true
            } else {
                updateState(ScreenShareState.STOPPING)
                captureHandler?.removeCallbacks(heartbeatRunnable)

                val handler = captureHandler
                val thread = captureThread
                val mp = mediaProjection
                val conn = serviceConnection

                mediaProjection = null
                captureHandler = null
                captureThread = null
                serviceConnection = null

                latch = CountDownLatch(1)
                stopLatch = latch
                waitForCapture = Looper.myLooper() != thread?.looper

                val teardown = Runnable {
                    // Read these on the capture thread so a queued setup or resize
                    // that creates the reader is closed by this teardown.
                    val vd = virtualDisplay
                    val reader = imageReader
                    virtualDisplay = null
                    imageReader = null
                    runCatching { vd?.release() }
                    runCatching { reader?.setOnImageAvailableListener(null, null) }
                    runCatching { reader?.close() }
                    runCatching { mp?.stop() }
                    synchronized(frameLock) {
                        lastFrameBuf = null
                        lastFrameW = 0
                        lastFrameH = 0
                    }
                    thread?.quitSafely()
                    Native.stopScreenShare()
                    updateState(ScreenShareState.IDLE)
                    synchronized(this@ScreenShareController) {
                        if (stopLatch === latch) stopLatch = null
                    }
                    latch.countDown()
                    mainHandler.post {
                        conn?.let { runCatching { appContext.unbindService(it) } }
                        runCatching { appContext.stopService(ScreenSharingService.intent(appContext)) }
                    }
                }

                if (handler != null && Looper.myLooper() != thread?.looper) {
                    handler.post(teardown)
                } else {
                    teardown.run()
                }
            }
        }
        if (waitForCapture) {
            latch.await(3, TimeUnit.SECONDS)
        }
    }

    private fun displaySizeAndDpi(): Triple<Int, Int, Int> {
        val dm = appContext.resources.displayMetrics
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val wm = appContext.getSystemService(WindowManager::class.java)
            val bounds = wm?.currentWindowMetrics?.bounds
            if (bounds != null && bounds.width() > 0 && bounds.height() > 0) {
                return Triple(bounds.width(), bounds.height(), dm.densityDpi)
            }
        }
        return Triple(max(dm.widthPixels, 720), max(dm.heightPixels, 1280), dm.densityDpi)
    }

    companion object {
        private const val MAX_EDGE = 1280
        private const val ALIGN = 16
        private const val TARGET_FPS = 15
        private const val HEARTBEAT_MS = 250L

        fun capAndAlign(rawW: Int, rawH: Int): Pair<Int, Int> {
            if (rawW <= 0 || rawH <= 0) return 1280 to 720
            var w = rawW.toFloat()
            var h = rawH.toFloat()
            val longest = max(w, h)
            if (longest > MAX_EDGE) {
                val scale = MAX_EDGE / longest
                w *= scale
                h *= scale
            }
            fun align(v: Float): Int {
                val iv = max(ALIGN, v.roundToInt())
                return ((iv + ALIGN - 1) / ALIGN) * ALIGN
            }
            return align(w) to align(h)
        }
    }
}
