package io.github.czoli1976.av2call

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.util.Log
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.camera.view.PreviewView
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext

enum class AppScreen { HOME, PREVIEW, CALL }

class MainActivity : ComponentActivity() {
    private lateinit var store: PreferencesStore
    private lateinit var audioRouter: AudioRouter
    private lateinit var cpuMonitor: CpuMonitor
    private lateinit var lowLatencyWifi: LowLatencyWifi
    private lateinit var cameraController: CameraController
    private lateinit var screenShareController: ScreenShareController

    private var pendingDeepLink = mutableStateOf<CallSettings?>(null)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        store = PreferencesStore(this)
        audioRouter = AudioRouter(this)
        cpuMonitor = CpuMonitor(this)
        lowLatencyWifi = LowLatencyWifi(this)
        cameraController = CameraController(this)
        screenShareController = (application as Av2CallApp).screenShareController

        if (savedInstanceState == null) {
            parseDeepLink(intent)?.let { pendingDeepLink.value = it }
        }

        setContent {
            MaterialTheme(colorScheme = darkColorScheme()) {
                Av2CallRoot()
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        parseDeepLink(intent)?.let { pendingDeepLink.value = it }
    }

    private fun parseDeepLink(intent: Intent?): CallSettings? {
        val link = intent?.data ?: return null
        if (link.scheme != "av2call") return null
        if (!link.isHierarchical) return null
        val base = store.loadSettings()
        val url = link.getQueryParameter("url").orEmpty().ifBlank { base.serverUrl }
        val token = link.getQueryParameter("token").orEmpty()
        val path = if (link.getQueryParameter("path") == "relay") VideoPath.RELAY else VideoPath.ROUTED
        val room = link.getQueryParameter("room").orEmpty().ifBlank { base.roomName }
        val codec = link.getQueryParameter("codec").orEmpty().lowercase().ifBlank { base.codec }
        val threads = link.getQueryParameter("threads")?.toIntOrNull() ?: base.av2Threads
        val preset = link.getQueryParameter("preset")?.toIntOrNull() ?: base.av2Preset
        val degParam = link.getQueryParameter("degradation").orEmpty().lowercase()
        val degradation = DegradationChoice.entries.find { it.id == degParam } ?: base.degradation
        val tileCols = link.getQueryParameter("tileCols")?.toIntOrNull() ?: -1
        val tileRows = link.getQueryParameter("tileRows")?.toIntOrNull() ?: -1
        return base.copy(
            serverUrl = url,
            token = token,
            path = path,
            roomName = room,
            codec = codec,
            av2Threads = threads,
            av2Preset = preset,
            degradation = degradation,
            av2TileCols = tileCols,
            av2TileRows = tileRows,
        ).sanitized()
    }

    private fun hasPermission(permission: String): Boolean =
        ContextCompat.checkSelfPermission(this, permission) == PackageManager.PERMISSION_GRANTED

    override fun onStop() {
        // Keep the call alive in background via CallService, but pause camera capture
        // cleanly while not visible.
        cameraController.unbind()
        super.onStop()
    }

    override fun onDestroy() {
        lowLatencyWifi.stop()
        cameraController.release()
        if (isFinishing) {
            screenShareController.stop()
            Native.leave()
            audioRouter.release()
            CallService.stop(this)
        }
        super.onDestroy()
    }

    @androidx.compose.runtime.Composable
    private fun Av2CallRoot() {
        val caps = remember { DeviceCaps.fromJson(runCatching { Native.capabilities() }.getOrNull()) }
        val restoredStatus = remember {
            CallStatusModel.fromJson(runCatching { Native.status() }.getOrNull())
        }
        val restoringCall = restoredStatus?.active == true
        var settings by remember { mutableStateOf(store.loadSettings()) }
        var recentRooms by remember { mutableStateOf(store.loadRecentRooms()) }
        var screen by remember { mutableStateOf(if (restoringCall) AppScreen.CALL else AppScreen.HOME) }
        var showSettings by remember { mutableStateOf(false) }
        var performanceSupport by remember { mutableStateOf<PerformanceSupport?>(null) }
        // What the call started with: a change in the menu counts from the next call
        var callSettings by remember { mutableStateOf(settings) }

        var hasCam by remember { mutableStateOf(hasPermission(Manifest.permission.CAMERA)) }
        var hasMic by remember { mutableStateOf(hasPermission(Manifest.permission.RECORD_AUDIO)) }
        var micMuted by remember { mutableStateOf(restoredStatus?.micMuted == true) }
        var camMuted by remember { mutableStateOf(restoredStatus?.camMuted == true) }
        var frontCamera by remember { mutableStateOf(true) }
        var speakerOn by rememberSaveable { mutableStateOf(true) }
        var showStats by remember { mutableStateOf(false) }
        var gridMode by remember { mutableStateOf(false) }
        var screenShareState by remember {
            mutableStateOf(
                if (restoringCall) screenShareController.currentState() else ScreenShareState.IDLE,
            )
        }
        var pinnedParticipantId by remember { mutableStateOf<String?>(null) }
        var lastVisibleRemoteIds by remember { mutableStateOf<List<String>>(emptyList()) }
        var statusMessage by remember { mutableStateOf("") }

        val screenShareLauncher = rememberLauncherForActivityResult(
            ActivityResultContracts.StartActivityForResult(),
        ) { result ->
            val data = result.data
            if (result.resultCode == RESULT_OK && data != null) {
                screenShareController.start(result.resultCode, data) { next ->
                    screenShareState = next
                }
            }
        }

        var callStatus by remember { mutableStateOf(restoredStatus ?: CallStatusModel()) }
        var sysMetrics by remember { mutableStateOf(SystemMetrics()) }
        var currentPreviewView by remember { mutableStateOf<PreviewView?>(null) }
        var resumeSeq by remember { mutableIntStateOf(0) }
        val lifecycleOwner = LocalLifecycleOwner.current

        DisposableEffect(lifecycleOwner) {
            val obs = LifecycleEventObserver { _, event ->
                if (event == Lifecycle.Event.ON_START) resumeSeq++
            }
            lifecycleOwner.lifecycle.addObserver(obs)
            onDispose { lifecycleOwner.lifecycle.removeObserver(obs) }
        }

        DisposableEffect(screenShareController) {
            screenShareController.setStateListener { next ->
                screenShareState = next
            }
            onDispose { screenShareController.setStateListener(null) }
        }

        val permLauncher = rememberLauncherForActivityResult(
            ActivityResultContracts.RequestMultiplePermissions(),
        ) { results ->
            hasCam = results[Manifest.permission.CAMERA] ?: hasPermission(Manifest.permission.CAMERA)
            hasMic = results[Manifest.permission.RECORD_AUDIO] ?: hasPermission(Manifest.permission.RECORD_AUDIO)
        }

        fun requestMediaPermissions() {
            val needed = buildList {
                add(Manifest.permission.CAMERA)
                add(Manifest.permission.RECORD_AUDIO)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    add(Manifest.permission.POST_NOTIFICATIONS)
                }
            }
            permLauncher.launch(needed.toTypedArray())
        }

        fun applySettings(next: CallSettings) {
            val destChanged = next.serverUrl != settings.serverUrl || next.roomName != settings.roomName
            settings = if (destChanged) next.copy(token = "").sanitized() else next.sanitized()
            store.saveSettings(settings)
        }

        fun startCall(cfg: CallSettings) {
            store.saveSettings(cfg)
            store.pushRecentRoom(cfg.roomName, cfg.serverUrl, cfg.path)
            recentRooms = store.loadRecentRooms()
            audioRouter.apply(speakerOn)
            callSettings = cfg
            Log.i("av2call", "Performance functions in this call: ${cfg.performanceSummary()}")
            Native.setPerformanceHints(
                frameTimes = PerformanceFunction.FRAME_TIMES in cfg.performance,
                loadHint = PerformanceFunction.LOAD_HINT in cfg.performance,
                splitTimes = PerformanceFunction.SPLIT_TIMES in cfg.performance,
            )
            // A link can replace a call that had it on
            if (PerformanceFunction.LOW_LATENCY_WIFI in cfg.performance) lowLatencyWifi.start() else lowLatencyWifi.stop()
            CallService.start(this@MainActivity, cfg.roomName)
            window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            val payload = cfg.toJson(
                device = "${Build.MODEL}, Android ${Build.VERSION.RELEASE}",
                publishVideo = hasCam,
                publishAudio = hasMic,
                micMuted = micMuted,
                camMuted = camMuted,
            )
            Native.join(payload)
            screen = AppScreen.CALL
        }

        fun leaveCall() {
            screenShareController.stop()
            screenShareState = ScreenShareState.IDLE
            Native.leave()
            cameraController.unbind()
            audioRouter.release()
            lowLatencyWifi.stop()
            CallService.stop(this@MainActivity)
            window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            pinnedParticipantId = null
            lastVisibleRemoteIds = emptyList()
            callStatus = CallStatusModel()
            screen = AppScreen.HOME
        }

        fun openPreview() {
            statusMessage = ""
            if (!hasCam || !hasMic) requestMediaPermissions()
            screen = AppScreen.PREVIEW
        }

        LaunchedEffect(restoringCall) {
            if (restoringCall) {
                window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                audioRouter.apply(speakerOn)
                screenShareState = screenShareController.currentState()
            }
        }

        // Load invitations into preview and wait for an explicit Join Call.
        val deepLink by pendingDeepLink
        LaunchedEffect(deepLink) {
            val linkCfg = deepLink ?: return@LaunchedEffect
            pendingDeepLink.value = null
            if (linkCfg.token.isBlank()) {
                statusMessage = "Invitation missing token"
                return@LaunchedEffect
            }
            if (screen == AppScreen.CALL) {
                leaveCall()
            }
            settings = linkCfg
            store.saveSettings(linkCfg)
            openPreview()
        }

        // Rebind CameraX whenever preview surface, screen, facing, resolution, or lifecycle changes
        LaunchedEffect(screen, currentPreviewView, frontCamera, camMuted, hasCam, settings.width, settings.height, settings.fps, resumeSeq) {
            val pv = currentPreviewView
            if ((screen == AppScreen.PREVIEW || screen == AppScreen.CALL) && hasCam && !camMuted && pv != null) {
                cameraController.bind(
                    owner = this@MainActivity,
                    previewView = pv,
                    front = frontCamera,
                    width = settings.width,
                    height = settings.height,
                    fps = settings.fps,
                    sendToCall = screen == AppScreen.CALL,
                )
            } else {
                cameraController.updateSendFrames(false)
                if (camMuted || screen == AppScreen.HOME) {
                    cameraController.unbind()
                }
            }
        }

        // Poll Rust call status every 250ms & CPU/thermal metrics every 500ms while in a call
        LaunchedEffect(screen) {
            var ticks = 0
            while (screen == AppScreen.CALL) {
                val latest = CallStatusModel.fromJson(Native.status())
                if (latest != null) {
                    val pinned = pinnedParticipantId
                    if (pinned != null && latest.participants.none { it.id == pinned }) {
                        pinnedParticipantId = null
                    }
                    callStatus = latest
                }
                if (ticks % 2 == 0) {
                    sysMetrics = cpuMonitor.sample()
                }
                ticks++
                delay(250)
            }
        }

        LaunchedEffect(showSettings) {
            // Each time, as a call can show that the phone refuses a function
            if (showSettings) {
                performanceSupport = withContext(Dispatchers.IO) { PerformanceSupport.read(applicationContext) }
            }
        }

        LaunchedEffect(screen, callSettings) {
            val readHeat = callSettings.easeWhenHot || PerformanceFunction.HEAT_READING in callSettings.performance
            val readCpu = PerformanceFunction.CPU_HEADROOM in callSettings.performance
            while (screen == AppScreen.CALL && (readHeat || readCpu)) {
                // Asks system services, so not on the main thread
                val hot = withContext(Dispatchers.IO) {
                    if (readCpu) CpuHeadroom.log(applicationContext)
                    readHeat && ThermalHeadroom.isHot(applicationContext)
                }
                val halfRate = hot && callSettings.easeWhenHot
                if (halfRate != cameraController.halfRate) {
                    Log.i("av2call", "Heat: sending ${if (halfRate) "half the" else "all"} frames")
                }
                cameraController.halfRate = halfRate
                delay(ThermalHeadroom.READ_EVERY_MS)
            }
            cameraController.halfRate = false
        }

        DisposableEffect(Unit) {
            onDispose {
                window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            }
        }

        when (screen) {
            AppScreen.HOME -> HomeScreen(
                settings = settings,
                recentRooms = recentRooms,
                onSettingsChange = { applySettings(it) },
                onOpenSettings = { showSettings = true },
                onPreview = { openPreview() },
                onPickRecent = { r ->
                    applySettings(settings.copy(roomName = r.room, serverUrl = r.url, path = r.path))
                },
                statusMessage = statusMessage,
            )

            AppScreen.PREVIEW -> PreviewScreen(
                settings = settings,
                hasCameraPermission = hasCam,
                hasMicPermission = hasMic,
                micMuted = micMuted,
                camMuted = camMuted,
                frontCamera = frontCamera,
                speakerOn = speakerOn,
                onBindPreview = { pv -> currentPreviewView = pv },
                onBack = {
                    cameraController.unbind()
                    currentPreviewView = null
                    screen = AppScreen.HOME
                },
                onOpenSettings = { showSettings = true },
                onToggleMic = { micMuted = !micMuted },
                onToggleCam = { camMuted = !camMuted },
                onFlipCam = { frontCamera = !frontCamera },
                onToggleSpeaker = { speakerOn = !speakerOn },
                onRequestPermissions = { requestMediaPermissions() },
                onJoin = { startCall(settings) },
            )

            AppScreen.CALL -> CallScreen(
                status = callStatus,
                sysMetrics = sysMetrics,
                showStats = showStats,
                gridMode = gridMode,
                screenSharing = screenShareState == ScreenShareState.SHARING || screenShareState == ScreenShareState.STARTING,
                pinnedParticipantId = pinnedParticipantId,
                micMuted = micMuted,
                camMuted = camMuted,
                speakerOn = speakerOn,
                hasCameraPermission = hasCam,
                onBindPipPreview = { pv -> currentPreviewView = pv },
                onToggleStats = { showStats = !showStats },
                onToggleGrid = { gridMode = !gridMode },
                onToggleScreenShare = {
                    if (screenShareState == ScreenShareState.IDLE) {
                        val intent = screenShareController.createConsentIntent()
                        if (intent != null) {
                            screenShareLauncher.launch(intent)
                        }
                    } else {
                        screenShareController.stop()
                        screenShareState = ScreenShareState.IDLE
                    }
                },
                onTogglePin = { pid ->
                    pinnedParticipantId = if (pinnedParticipantId == pid) null else pid
                },
                onVisibleParticipantsChanged = { ids ->
                    if (ids != lastVisibleRemoteIds) {
                        lastVisibleRemoteIds = ids
                        val json = org.json.JSONArray(ids).toString()
                        Native.setVisibleParticipants(json)
                    }
                },
                onToggleMic = {
                    micMuted = !micMuted
                    Native.setMicMuted(micMuted)
                },
                onToggleCam = {
                    camMuted = !camMuted
                    Native.setCamMuted(camMuted)
                },
                onFlipCam = { frontCamera = !frontCamera },
                onToggleSpeaker = {
                    speakerOn = !speakerOn
                    audioRouter.apply(speakerOn)
                },
                onOpenSettings = { showSettings = true },
                onLeave = { leaveCall() },
            )
        }

        if (showSettings) {
            SettingsSheet(
                settings = settings,
                caps = caps,
                performanceSupport = performanceSupport,
                inCall = screen == AppScreen.CALL,
                onChange = {
                    settings = it
                    store.saveSettings(it)
                },
                onApplyLive = {
                    val payload = settings.toJson(
                        device = "${Build.MODEL}, Android ${Build.VERSION.RELEASE}",
                        publishVideo = hasCam,
                        publishAudio = hasMic,
                        micMuted = micMuted,
                        camMuted = camMuted,
                    )
                    Native.applyConfig(payload)
                },
                onDismiss = { showSettings = false },
            )
        }
    }
}
