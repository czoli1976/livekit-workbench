package io.github.czoli1976.av2call

import android.content.Context
import android.view.Surface
import java.nio.ByteBuffer

/** JNI bridge to the Rust two-way calling engine (android/rust). */
object Native {
    init {
        System.loadLibrary("av2call")
    }

    /** Must be called once with applicationContext so PlatformAudio works on Android. */
    @JvmStatic external fun initializeContext(context: Context): Boolean

    /** Supported codecs and whether AV2 encode/decode are compiled in (JSON). */
    @JvmStatic external fun capabilities(): String

    /** Why the phone lacks frameTimes, loadHint or splitTimes (JSON). Those it has are left out. */
    @JvmStatic external fun performanceHintSupport(): String

    /** Which of them the encoders of the next call use. */
    @JvmStatic external fun setPerformanceHints(frameTimes: Boolean, loadHint: Boolean, splitTimes: Boolean)

    /** Joins the room with a CallConfig JSON payload. Ends any previous call. */
    @JvmStatic external fun join(configJson: String)

    @JvmStatic external fun leave()

    /** Registers or clears the drawing surface for a remote participant (or "relay"). */
    @JvmStatic external fun setSurface(participantId: String, surface: Surface?)

    /** Notifies the GPU renderer that the SurfaceView resized so it can re-letterbox immediately. */
    @JvmStatic external fun onSurfaceChanged(participantId: String, width: Int, height: Int)

    /** Feeds a CameraX YUV_420_888 frame directly to NativeVideoSource. Returns false if dropped. */
    @JvmStatic external fun pushVideoFrame(
        width: Int,
        height: Int,
        yBuf: ByteBuffer,
        yRowStride: Int,
        uBuf: ByteBuffer,
        uRowStride: Int,
        uPixelStride: Int,
        vBuf: ByteBuffer,
        vRowStride: Int,
        vPixelStride: Int,
        rotationDeg: Int,
        mirror: Boolean,
        timestampUs: Long,
    ): Boolean

    @JvmStatic external fun setMicMuted(muted: Boolean)

    @JvmStatic external fun setCamMuted(muted: Boolean)

    /** Republishes local media mid-call with updated PublishConfig/AV2/Audio JSON settings. */
    @JvmStatic external fun applyConfig(configJson: String)

    /** Sets visible remote participant IDs (JSON string array) so hidden overflow streams pause decode. */
    @JvmStatic external fun setVisibleParticipants(idsJson: String)

    /** Shared pure stage layout solver: JSON LayoutRequest -> JSON StageLayout. */
    @JvmStatic external fun computeLayout(requestJson: String): String?

    /** Starts publishing an in-process screen/content share track on the active room. */
    @JvmStatic external fun startScreenShare(width: Int, height: Int, fps: Int)

    /** Stops and unpublishes the active screen/content share track. */
    @JvmStatic external fun stopScreenShare()

    /** Feeds an RGBA_8888 MediaProjection frame (direct ByteBuffer) into the screen share track. */
    @JvmStatic external fun pushScreenRgbaFrame(
        width: Int,
        height: Int,
        rgbaBuf: ByteBuffer,
        rowStride: Int,
        timestampUs: Long,
    ): Boolean

    /** Current CallStatus JSON, or null if no call has been started. */
    @JvmStatic external fun status(): String?
}
