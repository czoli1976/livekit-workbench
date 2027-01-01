package io.github.czoli1976.av2call

import android.content.Context
import android.hardware.camera2.CaptureRequest
import android.hardware.display.DisplayManager
import android.os.Handler
import android.os.Looper
import android.util.Range
import android.util.Size
import android.view.Display
import androidx.annotation.OptIn
import androidx.camera.camera2.interop.Camera2Interop
import androidx.camera.camera2.interop.ExperimentalCamera2Interop
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageProxy
import androidx.camera.core.Preview
import androidx.camera.core.resolutionselector.AspectRatioStrategy
import androidx.camera.core.resolutionselector.ResolutionSelector
import androidx.camera.core.resolutionselector.ResolutionStrategy
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.core.content.ContextCompat
import androidx.lifecycle.LifecycleOwner
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors

/**
 * Owns CameraX preview + frame analysis. Uses STRATEGY_KEEP_ONLY_LATEST so late
 * frames are dropped instead of queued, and pushes YUV_420_888 directly over JNI.
 */
class CameraController(private val context: Context) {
    private val analyzerExecutor: ExecutorService = Executors.newSingleThreadExecutor()
    private var provider: ProcessCameraProvider? = null
    private var previewUseCase: Preview? = null
    private var analysisUseCase: ImageAnalysis? = null
    private var currentOwner: LifecycleOwner? = null
    private var currentPreviewView: PreviewView? = null
    private var frontCamera: Boolean = true
    private var targetWidth: Int = 640
    private var targetHeight: Int = 360
    private var targetFps: Int = 30
    private var sendFrames: Boolean = false

    /** Leaves out every other frame, to give the phone less to encode. */
    @Volatile
    var halfRate: Boolean = false
    private var skipNext: Boolean = false
    private var active: Boolean = false
    private var frameCounter: Int = 0
    private var lastFpsLogMs: Long = 0L

    private val displayManager = context.getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager
    private val displayListener = object : DisplayManager.DisplayListener {
        override fun onDisplayAdded(displayId: Int) = Unit
        override fun onDisplayRemoved(displayId: Int) = Unit
        override fun onDisplayChanged(displayId: Int) {
            // PreviewView manages Preview targetRotation itself; only ImageAnalysis needs it.
            analysisUseCase?.targetRotation = currentDisplayRotation()
        }
    }

    init {
        displayManager?.registerDisplayListener(displayListener, Handler(Looper.getMainLooper()))
    }

    private fun currentDisplayRotation(): Int {
        val d = displayManager?.getDisplay(Display.DEFAULT_DISPLAY)
        return d?.rotation ?: android.view.Surface.ROTATION_0
    }

    fun bind(
        owner: LifecycleOwner,
        previewView: PreviewView?,
        front: Boolean,
        width: Int,
        height: Int,
        fps: Int,
        sendToCall: Boolean,
    ) {
        currentOwner = owner
        currentPreviewView = previewView
        frontCamera = front
        targetWidth = width
        targetHeight = height
        targetFps = fps.coerceIn(15, 60)
        sendFrames = sendToCall
        active = true

        val future = ProcessCameraProvider.getInstance(context)
        future.addListener({
            val p = runCatching { future.get() }.getOrNull() ?: return@addListener
            provider = p
            if (active) rebind(p)
        }, ContextCompat.getMainExecutor(context))
    }

    fun updateSendFrames(send: Boolean) {
        sendFrames = send
    }

    fun unbind() {
        active = false
        provider?.unbindAll()
    }

    fun release() {
        active = false
        displayManager?.unregisterDisplayListener(displayListener)
        provider?.unbindAll()
        analyzerExecutor.shutdown()
    }

    private fun rebind(p: ProcessCameraProvider) {
        val owner = currentOwner ?: return
        p.unbindAll()

        val selector = if (frontCamera) {
            CameraSelector.DEFAULT_FRONT_CAMERA
        } else {
            CameraSelector.DEFAULT_BACK_CAMERA
        }
        val resSelector = ResolutionSelector.Builder()
            .setAspectRatioStrategy(AspectRatioStrategy.RATIO_16_9_FALLBACK_AUTO_STRATEGY)
            .setResolutionStrategy(
                ResolutionStrategy(
                    Size(targetWidth, targetHeight),
                    ResolutionStrategy.FALLBACK_RULE_CLOSEST_LOWER_THEN_HIGHER,
                ),
            )
            .build()

        val useCases = mutableListOf<androidx.camera.core.UseCase>()
        val rot = currentDisplayRotation()
        previewUseCase = null
        analysisUseCase = null

        currentPreviewView?.let { pv ->
            val preview = Preview.Builder()
                .setResolutionSelector(resSelector)
                .build()
            preview.setSurfaceProvider(pv.surfaceProvider)
            previewUseCase = preview
            useCases.add(preview)
        }

        if (sendFrames) {
            val analysisBuilder = ImageAnalysis.Builder()
                .setResolutionSelector(resSelector)
                .setTargetRotation(rot)
                .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
                .setOutputImageFormat(ImageAnalysis.OUTPUT_IMAGE_FORMAT_YUV_420_888)
            applyFpsRange(analysisBuilder)
            val analysis = analysisBuilder.build()
            analysis.setAnalyzer(analyzerExecutor) { image ->
                processImage(image)
            }
            analysisUseCase = analysis
            useCases.add(analysis)
        }

        runCatching {
            p.bindToLifecycle(owner, selector, *useCases.toTypedArray())
        }
    }

    @OptIn(ExperimentalCamera2Interop::class)
    private fun applyFpsRange(builder: ImageAnalysis.Builder) {
        runCatching {
            Camera2Interop.Extender(builder)
                .setCaptureRequestOption(
                    CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE,
                    Range(targetFps, targetFps),
                )
        }
    }

    private fun processImage(image: ImageProxy) {
        try {
            if (!sendFrames) return
            frameCounter++
            val nowMs = android.os.SystemClock.elapsedRealtime()
            if (lastFpsLogMs == 0L) lastFpsLogMs = nowMs
            val dt = nowMs - lastFpsLogMs
            if (dt >= 2000L) {
                val camFps = frameCounter * 1000.0 / dt
                android.util.Log.i("av2call", "CameraX capture: ${image.width}x${image.height} rot=${image.imageInfo.rotationDegrees} fps=${"%.1f".format(camFps)}")
                frameCounter = 0
                lastFpsLogMs = nowMs
            }
            skipNext = halfRate && !skipNext
            if (skipNext) return
            val planes = image.planes
            if (planes.size < 3) return
            val y = planes[0]
            val u = planes[1]
            val v = planes[2]
            Native.pushVideoFrame(
                width = image.width,
                height = image.height,
                yBuf = y.buffer,
                yRowStride = y.rowStride,
                uBuf = u.buffer,
                uRowStride = u.rowStride,
                uPixelStride = u.pixelStride,
                vBuf = v.buffer,
                vRowStride = v.rowStride,
                vPixelStride = v.pixelStride,
                rotationDeg = image.imageInfo.rotationDegrees,
                mirror = frontCamera,
                timestampUs = image.imageInfo.timestamp / 1000L,
            )
        } finally {
            image.close()
        }
    }
}
