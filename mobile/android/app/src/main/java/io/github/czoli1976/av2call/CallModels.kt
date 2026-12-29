package io.github.czoli1976.av2call

import android.content.Context
import android.content.SharedPreferences
import org.json.JSONArray
import org.json.JSONObject

enum class VideoPath(val id: String, val label: String) {
    RELAY("relay", "Relay (P2P)"),
    ROUTED("routed", "Routed (SFU)"),
}

enum class EncoderChoice(val id: String, val label: String) {
    AUTO("auto", "Automatic"),
    HARDWARE("hardware", "Hardware"),
    SOFTWARE("software", "Software"),
}

enum class DegradationChoice(val id: String, val label: String) {
    RESOLUTION("maintain_resolution", "Resolution"),
    FRAMERATE("maintain_framerate", "FPS"),
    BALANCED("balanced", "Balance"),
    DISABLED("disabled", "None"),
}

enum class LayeringChoice(val id: String, val label: String) {
    SINGLE("single", "Single"),
    SIMULCAST("simulcast", "Simulcast"),
    SVC("svc", "SVC"),
}

enum class Av2Profile(val value: Int, val label: String) {
    FLAT(0, "Flat (L1T1)"),
    GROUPS2(1, "Groups of 2 frames"),
    GROUPS4(2, "Groups of 4 frames"),
}

/** Settings mirroring Workbench PublishConfig, av2::Options, and AudioConfig. */
data class CallSettings(
    val serverUrl: String = "ws://127.0.0.1:17980",
    val roomName: String = "workbench",
    val displayName: String = "Android",
    val token: String = "",
    val path: VideoPath = VideoPath.ROUTED,
    val codec: String = "av1",
    val encoder: EncoderChoice = EncoderChoice.AUTO,
    val width: Int = 640,
    val height: Int = 360,
    val fps: Int = 30,
    val bitrateMbps: Double = 1.0,
    val degradation: DegradationChoice = DegradationChoice.BALANCED,
    val layering: LayeringChoice = LayeringChoice.SINGLE,
    val svcMode: String = "L1T3",
    val av2Preset: Int = 13,
    val av2Threads: Int = 0,
    val av2Profile: Av2Profile = Av2Profile.FLAT,
    val av2TileCols: Int = -1,
    val av2TileRows: Int = -1,
    val audioBitrateKbps: Int = 32,
    val audioDtx: Boolean = true,
    val audioRed: Boolean = true,
    val audioEchoCancellation: Boolean = true,
    val audioNoiseSuppression: Boolean = true,
    val audioAutoGain: Boolean = true,
) {
    fun sanitized(): CallSettings {
        val layers = if (codec == "av2") LayeringChoice.SINGLE else layering
        val profile = if (codec == "av2" && path == VideoPath.ROUTED) Av2Profile.FLAT else av2Profile
        return copy(layering = layers, av2Profile = profile)
    }

    fun toJson(
        device: String,
        publishVideo: Boolean,
        publishAudio: Boolean,
        overrideUrl: String = serverUrl,
        overrideToken: String = token,
        overridePath: VideoPath = path,
    ): String {
        val s = sanitized()
        return JSONObject().apply {
            put("url", overrideUrl.trim())
            put("token", overrideToken.trim())
            put("device", device)
            put("path", overridePath.id)
            put("publishVideo", publishVideo)
            put("publishAudio", publishAudio)
            put("codec", s.codec)
            put("encoder", s.encoder.id)
            put("width", s.width)
            put("height", s.height)
            put("fps", s.fps)
            put("maxFps", s.fps)
            put("bitrateBps", (s.bitrateMbps * 1_000_000.0).toLong())
            put("degradation", s.degradation.id)
            put("layering", s.layering.id)
            if (s.layering == LayeringChoice.SVC) put("svcMode", s.svcMode)
            put("av2Preset", s.av2Preset)
            put("av2Threads", s.av2Threads)
            put("av2Profile", s.av2Profile.value)
            put("av2TileCols", s.av2TileCols)
            put("av2TileRows", s.av2TileRows)
            put("audioBitrateBps", s.audioBitrateKbps * 1000L)
            put("audioDtx", s.audioDtx)
            put("audioRed", s.audioRed)
            put("audioEchoCancellation", s.audioEchoCancellation)
            put("audioNoiseSuppression", s.audioNoiseSuppression)
            put("audioAutoGain", s.audioAutoGain)
        }.toString()
    }
}

data class RecentRoom(
    val room: String,
    val url: String,
    val path: VideoPath,
    val timestampMs: Long,
)

data class CodecCapInfo(
    val id: String,
    val name: String,
    val hardwareEncode: Boolean,
    val softwareEncode: Boolean,
    val decode: Boolean,
)

data class DeviceCaps(
    val codecs: List<CodecCapInfo> = emptyList(),
    val hasAv2Encode: Boolean = false,
    val hasAv2Decode: Boolean = false,
) {
    fun supportsCodec(id: String): Boolean {
        val c = codecs.find { it.id == id } ?: return id in listOf("vp8", "vp9", "av1", "h264")
        return c.hardwareEncode || c.softwareEncode || c.decode
    }

    companion object {
        fun fromJson(raw: String?): DeviceCaps {
            if (raw.isNullOrBlank()) return DeviceCaps()
            return runCatching {
                val obj = JSONObject(raw)
                val arr = obj.optJSONArray("codecs") ?: JSONArray()
                val list = (0 until arr.length()).map { idx ->
                    val o = arr.getJSONObject(idx)
                    CodecCapInfo(
                        id = o.optString("id"),
                        name = o.optString("name"),
                        hardwareEncode = o.optBoolean("hardwareEncode"),
                        softwareEncode = o.optBoolean("softwareEncode"),
                        decode = o.optBoolean("decode"),
                    )
                }
                DeviceCaps(
                    codecs = list,
                    hasAv2Encode = obj.optBoolean("hasAv2Encode"),
                    hasAv2Decode = obj.optBoolean("hasAv2Decode"),
                )
            }.getOrDefault(DeviceCaps())
        }
    }
}

data class OutboundStatsModel(
    val codec: String = "",
    val encoder: String = "",
    val hardware: Boolean = false,
    val width: Int = 0,
    val height: Int = 0,
    val fps: Double = 0.0,
    val mbps: Double = 0.0,
    val encodeMs: Double = 0.0,
    val qualityLimit: String = "",
)

data class InboundStatsModel(
    val codec: String = "",
    val decoder: String = "",
    val hardware: Boolean = false,
    val width: Int = 0,
    val height: Int = 0,
    val fps: Double = 0.0,
    val mbps: Double = 0.0,
    val decodeMs: Double = 0.0,
    val jitterBufferMs: Double = 0.0,
    val freezes: Int = 0,
    val freezeSeconds: Double = 0.0,
    val lost: Long = 0,
    val lossRatio: Double = 0.0,
)

data class ParticipantModel(
    val id: String,
    val name: String,
    val hasVideo: Boolean,
    val videoMuted: Boolean,
    val audioMuted: Boolean,
    val remoteCodecAttr: String,
    val remoteEncoderAttr: String,
    val stats: InboundStatsModel,
)

data class CallStatusModel(
    val active: Boolean = false,
    val state: String = "idle",
    val text: String = "",
    val roomName: String = "",
    val path: String = "routed",
    val canPublish: Boolean = false,
    val micMuted: Boolean = false,
    val camMuted: Boolean = false,
    val localStats: OutboundStatsModel = OutboundStatsModel(),
    val participants: List<ParticipantModel> = emptyList(),
) {
    companion object {
        fun fromJson(raw: String?): CallStatusModel? {
            if (raw.isNullOrBlank()) return null
            return runCatching {
                val o = JSONObject(raw)
                val ls = o.optJSONObject("localStats")
                val localStats = if (ls != null) {
                    OutboundStatsModel(
                        codec = ls.optString("codec"),
                        encoder = ls.optString("encoder"),
                        hardware = ls.optBoolean("hardware"),
                        width = ls.optInt("width"),
                        height = ls.optInt("height"),
                        fps = ls.optDouble("fps", 0.0),
                        mbps = ls.optDouble("mbps", 0.0),
                        encodeMs = ls.optDouble("encodeMs", 0.0),
                        qualityLimit = ls.optString("qualityLimit"),
                    )
                } else OutboundStatsModel()

                val pArr = o.optJSONArray("participants") ?: JSONArray()
                val participants = (0 until pArr.length()).map { i ->
                    val po = pArr.getJSONObject(i)
                    val so = po.optJSONObject("stats")
                    val st = if (so != null) {
                        InboundStatsModel(
                            codec = so.optString("codec"),
                            decoder = so.optString("decoder"),
                            hardware = so.optBoolean("hardware"),
                            width = so.optInt("width"),
                            height = so.optInt("height"),
                            fps = so.optDouble("fps", 0.0),
                            mbps = so.optDouble("mbps", 0.0),
                            decodeMs = so.optDouble("decodeMs", 0.0),
                            jitterBufferMs = so.optDouble("jitterBufferMs", 0.0),
                            freezes = so.optInt("freezes"),
                            freezeSeconds = so.optDouble("freezeSeconds", 0.0),
                            lost = so.optLong("lost"),
                            lossRatio = so.optDouble("lossRatio", 0.0),
                        )
                    } else InboundStatsModel()
                    ParticipantModel(
                        id = po.optString("id"),
                        name = po.optString("name"),
                        hasVideo = po.optBoolean("hasVideo"),
                        videoMuted = po.optBoolean("videoMuted"),
                        audioMuted = po.optBoolean("audioMuted"),
                        remoteCodecAttr = po.optString("remoteCodecAttr"),
                        remoteEncoderAttr = po.optString("remoteEncoderAttr"),
                        stats = st,
                    )
                }

                CallStatusModel(
                    active = o.optBoolean("active"),
                    state = o.optString("state", "idle"),
                    text = o.optString("text"),
                    roomName = o.optString("roomName"),
                    path = o.optString("path", "routed"),
                    canPublish = o.optBoolean("canPublish"),
                    micMuted = o.optBoolean("micMuted"),
                    camMuted = o.optBoolean("camMuted"),
                    localStats = localStats,
                    participants = participants,
                )
            }.getOrNull()
        }
    }
}

class PreferencesStore(context: Context) {
    private val prefs: SharedPreferences =
        context.getSharedPreferences("av2_call_prefs", Context.MODE_PRIVATE)

    fun loadSettings(): CallSettings {
        val codec = prefs.getString("codec", "av1") ?: "av1"
        val pathId = prefs.getString("path", "routed") ?: "routed"
        val path = VideoPath.entries.find { it.id == pathId } ?: VideoPath.ROUTED
        val encId = prefs.getString("encoder", "auto") ?: "auto"
        val degId = prefs.getString("degradation", "balanced") ?: "balanced"
        val layerId = prefs.getString("layering", "single") ?: "single"
        val profVal = prefs.getInt("av2Profile", 0)
        val migratedM13 = prefs.getBoolean("av2PresetMigratedTo13", false)
        var av2Preset = prefs.getInt("av2Preset", 13)
        if (!migratedM13) {
            val editor = prefs.edit().putBoolean("av2PresetMigratedTo13", true)
            if (prefs.contains("av2Preset") && av2Preset == 12) {
                av2Preset = 13
                editor.putInt("av2Preset", 13)
            }
            editor.apply()
        }
        return CallSettings(
            serverUrl = prefs.getString("serverUrl", "ws://127.0.0.1:17980") ?: "ws://127.0.0.1:17980",
            roomName = prefs.getString("roomName", "workbench") ?: "workbench",
            displayName = prefs.getString("displayName", "Android") ?: "Android",
            path = path,
            codec = codec,
            encoder = EncoderChoice.entries.find { it.id == encId } ?: EncoderChoice.AUTO,
            width = prefs.getInt("width", 640),
            height = prefs.getInt("height", 360),
            fps = prefs.getInt("fps", 30),
            bitrateMbps = prefs.getFloat("bitrateMbps", 1.0f).toDouble(),
            degradation = DegradationChoice.entries.find { it.id == degId } ?: DegradationChoice.BALANCED,
            layering = LayeringChoice.entries.find { it.id == layerId } ?: LayeringChoice.SINGLE,
            svcMode = prefs.getString("svcMode", "L1T3") ?: "L1T3",
            av2Preset = av2Preset,
            av2Threads = prefs.getInt("av2Threads", 0),
            av2Profile = Av2Profile.entries.find { it.value == profVal } ?: Av2Profile.FLAT,
            audioBitrateKbps = prefs.getInt("audioBitrateKbps", 32),
            audioDtx = prefs.getBoolean("audioDtx", true),
            audioRed = prefs.getBoolean("audioRed", true),
            audioEchoCancellation = prefs.getBoolean("audioEchoCancellation", true),
            audioNoiseSuppression = prefs.getBoolean("audioNoiseSuppression", true),
            audioAutoGain = prefs.getBoolean("audioAutoGain", true),
        ).sanitized()
    }

    fun saveSettings(s: CallSettings) {
        val c = s.sanitized()
        // Never persist join tokens to SharedPreferences.
        prefs.edit()
            .putString("serverUrl", c.serverUrl)
            .putString("roomName", c.roomName)
            .putString("displayName", c.displayName)
            .putString("path", c.path.id)
            .putString("codec", c.codec)
            .putString("encoder", c.encoder.id)
            .putInt("width", c.width)
            .putInt("height", c.height)
            .putInt("fps", c.fps)
            .putFloat("bitrateMbps", c.bitrateMbps.toFloat())
            .putString("degradation", c.degradation.id)
            .putString("layering", c.layering.id)
            .putString("svcMode", c.svcMode)
            .putInt("av2Preset", c.av2Preset)
            .putInt("av2Threads", c.av2Threads)
            .putInt("av2Profile", c.av2Profile.value)
            .putInt("audioBitrateKbps", c.audioBitrateKbps)
            .putBoolean("audioDtx", c.audioDtx)
            .putBoolean("audioRed", c.audioRed)
            .putBoolean("audioEchoCancellation", c.audioEchoCancellation)
            .putBoolean("audioNoiseSuppression", c.audioNoiseSuppression)
            .putBoolean("audioAutoGain", c.audioAutoGain)
            .apply()
    }

    fun loadRecentRooms(): List<RecentRoom> {
        val raw = prefs.getString("recentRooms", "[]") ?: "[]"
        return runCatching {
            val arr = JSONArray(raw)
            (0 until arr.length()).map { i ->
                val o = arr.getJSONObject(i)
                val p = VideoPath.entries.find { it.id == o.optString("path") } ?: VideoPath.ROUTED
                RecentRoom(
                    room = o.optString("room"),
                    url = o.optString("url"),
                    path = p,
                    timestampMs = o.optLong("ts"),
                )
            }
        }.getOrDefault(emptyList())
    }

    fun pushRecentRoom(room: String, url: String, path: VideoPath) {
        if (url.isBlank()) return
        val name = room.ifBlank { "room" }
        val updated = (listOf(RecentRoom(name, url, path, System.currentTimeMillis())) +
            loadRecentRooms().filterNot { it.url == url && it.room == name }).take(5)
        val arr = JSONArray()
        for (r in updated) {
            arr.put(JSONObject().apply {
                put("room", r.room)
                put("url", r.url)
                put("path", r.path.id)
                put("ts", r.timestampMs)
            })
        }
        prefs.edit().putString("recentRooms", arr.toString()).apply()
    }
}
