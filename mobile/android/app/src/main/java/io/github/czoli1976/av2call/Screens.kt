package io.github.czoli1976.av2call

import android.content.res.Configuration
import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.camera.view.PreviewView
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.BarChart
import androidx.compose.material.icons.filled.CallEnd
import androidx.compose.material.icons.filled.Cameraswitch
import androidx.compose.material.icons.filled.GridView
import androidx.compose.material.icons.filled.Link
import androidx.compose.material.icons.filled.Mic
import androidx.compose.material.icons.filled.MicOff
import androidx.compose.material.icons.filled.Person
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.Videocam
import androidx.compose.material.icons.filled.VideocamOff
import androidx.compose.material.icons.filled.VolumeUp
import androidx.compose.material.icons.filled.Hearing
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import java.util.Locale

private val ScreenBg = Color(0xFF101318)
private val CardBg = Color(0xFF181C23)
private val CardBorder = Color(0x1FFFFFFF)
private val AccentBlue = Color(0xFF2563EB)
private val JoinGreen = Color(0xFF059669)
private val LeaveRed = Color(0xFFDC2626)
private val MutedText = Color(0x99FFFFFF)

@Composable
fun HomeScreen(
    settings: CallSettings,
    recentRooms: List<RecentRoom>,
    onSettingsChange: (CallSettings) -> Unit,
    onOpenSettings: () -> Unit,
    onPreview: () -> Unit,
    onPickRecent: (RecentRoom) -> Unit,
    statusMessage: String,
) {
    val fieldColors = OutlinedTextFieldDefaults.colors(
        focusedTextColor = Color.White,
        unfocusedTextColor = Color.White,
        focusedBorderColor = Color(0xFF60A5FA),
        unfocusedBorderColor = CardBorder,
        focusedLabelColor = Color(0xFF93C5FD),
        unfocusedLabelColor = MutedText,
        cursorColor = Color(0xFF60A5FA),
    )

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(ScreenBg)
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 16.dp, vertical = 14.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column {
                Text("AV2 Call", fontSize = 22.sp, fontWeight = FontWeight.Bold, color = Color.White)
                Text("LiveKit · SVT-AV2 / dav2d", fontSize = 12.sp, color = MutedText)
            }
            Box(
                modifier = Modifier
                    .size(40.dp)
                    .clip(CircleShape)
                    .background(Color(0x1AFFFFFF))
                    .clickable(onClick = onOpenSettings),
                contentAlignment = Alignment.Center,
            ) {
                Icon(Icons.Default.Settings, contentDescription = "Settings", tint = Color.White)
            }
        }

        // Deep-link ready pill
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(Color(0x1F10B981), RoundedCornerShape(12.dp))
                .border(1.dp, Color(0x4034D399), RoundedCornerShape(12.dp))
                .padding(horizontal = 12.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Icon(Icons.Default.Link, contentDescription = null, tint = Color(0xFF6EE7B7), modifier = Modifier.size(16.dp))
            Text(
                "Ready for av2call:// Workbench invites",
                fontSize = 12.sp,
                color = Color(0xFFA7F3D0),
            )
        }

        if (statusMessage.isNotBlank()) {
            Text(statusMessage, fontSize = 12.sp, color = Color(0xFFFCD34D))
        }

        // Join card
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .background(CardBg, RoundedCornerShape(18.dp))
                .border(1.dp, CardBorder, RoundedCornerShape(18.dp))
                .padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            OutlinedTextField(
                value = settings.serverUrl,
                onValueChange = { onSettingsChange(settings.copy(serverUrl = it)) },
                label = { Text("Server URL") },
                singleLine = true,
                colors = fieldColors,
                modifier = Modifier.fillMaxWidth(),
            )
            Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                OutlinedTextField(
                    value = settings.roomName,
                    onValueChange = { onSettingsChange(settings.copy(roomName = it)) },
                    label = { Text("Room") },
                    singleLine = true,
                    colors = fieldColors,
                    modifier = Modifier.weight(1f),
                )
                OutlinedTextField(
                    value = settings.displayName,
                    onValueChange = { onSettingsChange(settings.copy(displayName = it)) },
                    label = { Text("Your name") },
                    singleLine = true,
                    colors = fieldColors,
                    modifier = Modifier.weight(1f),
                )
            }
            OutlinedTextField(
                value = settings.token,
                onValueChange = { onSettingsChange(settings.copy(token = it)) },
                label = { Text("Join token (from Workbench or script)") },
                singleLine = true,
                visualTransformation = PasswordVisualTransformation(),
                colors = fieldColors,
                modifier = Modifier.fillMaxWidth(),
            )

            Text("AV2 path", fontSize = 12.sp, color = MutedText)
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(ScreenBg, RoundedCornerShape(12.dp))
                    .border(1.dp, CardBorder, RoundedCornerShape(12.dp))
                    .padding(4.dp),
                horizontalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                VideoPath.entries.forEach { p ->
                    val selected = settings.path == p
                    Box(
                        modifier = Modifier
                            .weight(1f)
                            .height(36.dp)
                            .clip(RoundedCornerShape(9.dp))
                            .background(if (selected) AccentBlue else Color.Transparent)
                            .clickable { onSettingsChange(settings.copy(path = p).sanitized()) },
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(
                            p.label,
                            fontSize = 12.sp,
                            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                            color = if (selected) Color.White else MutedText,
                        )
                    }
                }
            }

            Button(
                onClick = onPreview,
                colors = ButtonDefaults.buttonColors(containerColor = AccentBlue),
                shape = RoundedCornerShape(12.dp),
                modifier = Modifier.fillMaxWidth().height(46.dp),
            ) {
                Text("Preview & Join", fontSize = 14.sp, fontWeight = FontWeight.SemiBold, color = Color.White)
            }
        }

        // Current outgoing summary
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(CardBg, RoundedCornerShape(14.dp))
                .border(1.dp, CardBorder, RoundedCornerShape(14.dp))
                .clickable(onClick = onOpenSettings)
                .padding(horizontal = 14.dp, vertical = 12.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column {
                Text("Outgoing media", fontSize = 11.sp, color = MutedText)
                Text(
                    String.format(
                        Locale.US,
                        "%s · %d×%d @ %d fps · %.1f Mbps",
                        settings.codec.uppercase(),
                        settings.width,
                        settings.height,
                        settings.fps,
                        settings.bitrateMbps,
                    ),
                    fontSize = 13.sp,
                    fontWeight = FontWeight.Medium,
                    color = Color.White,
                )
            }
            Text("Edit", fontSize = 12.sp, fontWeight = FontWeight.SemiBold, color = Color(0xFF60A5FA))
        }

        if (recentRooms.isNotEmpty()) {
            Text("Recent rooms", fontSize = 12.sp, fontWeight = FontWeight.Medium, color = MutedText)
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                recentRooms.forEach { r ->
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .background(Color(0xFF161A21), RoundedCornerShape(14.dp))
                            .border(1.dp, CardBorder, RoundedCornerShape(14.dp))
                            .clickable { onPickRecent(r) }
                            .padding(horizontal = 14.dp, vertical = 12.dp),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text(r.room, fontSize = 13.sp, fontWeight = FontWeight.Medium, color = Color.White)
                            Text(
                                r.url,
                                fontSize = 11.sp,
                                fontFamily = FontFamily.Monospace,
                                color = MutedText,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        Spacer(Modifier.width(8.dp))
                        Text(r.path.label, fontSize = 11.sp, color = Color(0xFF93C5FD), fontWeight = FontWeight.Medium)
                    }
                }
            }
        }
    }
}

@Composable
fun PreviewScreen(
    settings: CallSettings,
    hasCameraPermission: Boolean,
    hasMicPermission: Boolean,
    micMuted: Boolean,
    camMuted: Boolean,
    frontCamera: Boolean,
    speakerOn: Boolean,
    onBindPreview: (PreviewView) -> Unit,
    onBack: () -> Unit,
    onOpenSettings: () -> Unit,
    onToggleMic: () -> Unit,
    onToggleCam: () -> Unit,
    onFlipCam: () -> Unit,
    onToggleSpeaker: () -> Unit,
    onRequestPermissions: () -> Unit,
    onJoin: () -> Unit,
) {
    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(Color(0xFF0C0F13))
            .padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Box(
            modifier = Modifier
                .weight(1f)
                .fillMaxWidth()
                .clip(RoundedCornerShape(26.dp))
                .background(Color(0xFF1A2220))
                .border(1.dp, CardBorder, RoundedCornerShape(26.dp)),
        ) {
            if (hasCameraPermission && !camMuted) {
                AndroidView(
                    factory = { ctx ->
                        PreviewView(ctx).apply {
                            scaleType = PreviewView.ScaleType.FILL_CENTER
                            implementationMode = PreviewView.ImplementationMode.COMPATIBLE
                            onBindPreview(this)
                        }
                    },
                    update = { pv -> onBindPreview(pv) },
                    modifier = Modifier.fillMaxSize(),
                )
            } else {
                Column(
                    modifier = Modifier.align(Alignment.Center).padding(24.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Icon(
                        if (!hasCameraPermission) Icons.Default.VideocamOff else Icons.Default.Person,
                        contentDescription = null,
                        tint = MutedText,
                        modifier = Modifier.size(48.dp),
                    )
                    Text(
                        if (!hasCameraPermission) "Camera permission needed for video" else "Camera is off",
                        color = Color.White,
                        fontSize = 14.sp,
                    )
                    if (!hasCameraPermission || !hasMicPermission) {
                        Button(onClick = onRequestPermissions) {
                            Text("Grant Permissions")
                        }
                    }
                }
            }

            // Top overlay
            Row(
                modifier = Modifier.fillMaxWidth().padding(12.dp).align(Alignment.TopCenter),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                RoundIconButton(Icons.AutoMirrored.Filled.ArrowBack, "Back", onClick = onBack)
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                    RuntimeCodecBadge(
                        codec = settings.codec.uppercase(),
                        implementation = if (settings.codec == "av2") "SVT-AV2" else settings.encoder.label,
                        hardware = settings.encoder == EncoderChoice.HARDWARE,
                    )
                    RoundIconButton(Icons.Default.Settings, "Settings", onClick = onOpenSettings)
                }
            }

            // Control pills
            Row(
                modifier = Modifier.align(Alignment.BottomCenter).padding(bottom = 16.dp),
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                RoundControlButton(
                    icon = if (micMuted) Icons.Default.MicOff else Icons.Default.Mic,
                    activeAlert = micMuted,
                    onClick = onToggleMic,
                )
                RoundControlButton(
                    icon = if (camMuted) Icons.Default.VideocamOff else Icons.Default.Videocam,
                    activeAlert = camMuted,
                    onClick = onToggleCam,
                )
                RoundControlButton(icon = Icons.Default.Cameraswitch, onClick = onFlipCam)
                RoundControlButton(
                    icon = if (speakerOn) Icons.Default.VolumeUp else Icons.Default.Hearing,
                    onClick = onToggleSpeaker,
                )
            }
        }

        Column(verticalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.padding(horizontal = 4.dp)) {
            Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                Column {
                    Text(settings.roomName.ifBlank { "workbench" }, color = Color.White, fontWeight = FontWeight.SemiBold, fontSize = 15.sp)
                    Text(
                        "${settings.path.label} · ${if (speakerOn) "Speaker" else "Earpiece"} · ${if (frontCamera) "Front" else "Rear"}",
                        color = MutedText,
                        fontSize = 12.sp,
                    )
                }
                Text("${settings.fps} fps", color = Color(0xCCFFFFFF), fontFamily = FontFamily.Monospace, fontSize = 12.sp)
            }
            Button(
                onClick = onJoin,
                enabled = settings.serverUrl.isNotBlank() && settings.token.isNotBlank(),
                colors = ButtonDefaults.buttonColors(containerColor = JoinGreen),
                shape = RoundedCornerShape(14.dp),
                modifier = Modifier.fillMaxWidth().height(48.dp),
            ) {
                Text(
                    if (settings.token.isBlank()) "Enter token on Home to join" else "Join Call",
                    color = Color.White,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.SemiBold,
                )
            }
        }
    }
}

@Composable
fun CallScreen(
    status: CallStatusModel,
    sysMetrics: SystemMetrics,
    showStats: Boolean,
    gridMode: Boolean,
    micMuted: Boolean,
    camMuted: Boolean,
    speakerOn: Boolean,
    hasCameraPermission: Boolean,
    onBindPipPreview: (PreviewView) -> Unit,
    onToggleStats: () -> Unit,
    onToggleGrid: () -> Unit,
    onToggleMic: () -> Unit,
    onToggleCam: () -> Unit,
    onFlipCam: () -> Unit,
    onToggleSpeaker: () -> Unit,
    onOpenSettings: () -> Unit,
    onLeave: () -> Unit,
) {
    var pipCorner by remember { mutableIntStateOf(0) } // 0=BR, 1=BL, 2=TL, 3=TR
    val pipAlignment = when (pipCorner) {
        1 -> Alignment.BottomStart
        2 -> Alignment.TopStart
        3 -> Alignment.TopEnd
        else -> Alignment.BottomEnd
    }
    val participants = status.participants
    val showGrid = gridMode || participants.size > 1
    val isLandscape = LocalConfiguration.current.orientation == Configuration.ORIENTATION_LANDSCAPE
    val pipW = if (isLandscape) 148.dp else 104.dp
    val pipH = if (isLandscape) 104.dp else 148.dp
    val pipPadTop = if (pipCorner >= 2) (if (isLandscape) 56.dp else 72.dp) else 0.dp
    val pipPadBottom = if (pipCorner < 2) (if (isLandscape) 72.dp else 86.dp) else 0.dp

    Box(modifier = Modifier.fillMaxSize().background(Color.Black)) {
        // Video Stage
        if (participants.isEmpty()) {
            Box(modifier = Modifier.fillMaxSize().background(Color(0xFF121821)), contentAlignment = Alignment.Center) {
                Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Icon(Icons.Default.Person, contentDescription = null, tint = Color(0x66FFFFFF), modifier = Modifier.size(56.dp))
                    Text(status.text.ifBlank { "Waiting for participants…" }, color = Color(0xCCFFFFFF), fontSize = 14.sp)
                }
            }
        } else if (showGrid) {
            val includeSelf = status.canPublish && hasCameraPermission
            val tiles: List<ParticipantModel?> = buildList {
                addAll(participants)
                if (includeSelf) add(null) // null represents the local self-view tile
            }
            Column(
                modifier = Modifier.fillMaxSize().padding(top = 60.dp, bottom = 78.dp, start = 6.dp, end = 6.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                tiles.chunked(2).forEach { row ->
                    Row(modifier = Modifier.weight(1f).fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        row.forEach { p ->
                            if (p != null) {
                                key(p.id) {
                                    RemoteParticipantTile(p, modifier = Modifier.weight(1f).fillMaxSize())
                                }
                            } else {
                                key("local-self") {
                                    Box(
                                        modifier = Modifier
                                            .weight(1f)
                                            .fillMaxSize()
                                            .clip(RoundedCornerShape(16.dp))
                                            .background(Color(0xFF18221E))
                                            .border(1.dp, Color(0x5534D399), RoundedCornerShape(16.dp)),
                                    ) {
                                        LocalPipPreview(camMuted, onBindPipPreview, Modifier.fillMaxSize())
                                        RuntimeCodecBadge(
                                            codec = status.localStats.codec,
                                            implementation = status.localStats.encoder,
                                            hardware = status.localStats.hardware,
                                            modifier = Modifier.align(Alignment.TopStart).padding(8.dp),
                                        )
                                    }
                                }
                            }
                        }
                        if (row.size == 1) {
                            Spacer(Modifier.weight(1f))
                        }
                    }
                }
            }
        } else {
            val first = participants.first()
            key(first.id) {
                RemoteParticipantTile(
                    first,
                    showOverlays = false,
                    modifier = Modifier.fillMaxSize(),
                )
            }
        }

        // Movable self-view PiP in 1:1 mode
        if (!showGrid && status.canPublish && hasCameraPermission) {
            Box(
                modifier = Modifier
                    .align(pipAlignment)
                    .padding(top = pipPadTop, bottom = pipPadBottom, start = 12.dp, end = 12.dp)
                    .size(width = pipW, height = pipH)
                    .clip(RoundedCornerShape(16.dp))
                    .background(Color(0xFF18221E))
                    .border(1.dp, Color(0x44FFFFFF), RoundedCornerShape(16.dp))
                    .clickable { pipCorner = (pipCorner + 1) % 4 },
            ) {
                LocalPipPreview(camMuted, onBindPipPreview, Modifier.fillMaxSize())
                RuntimeCodecBadge(
                    codec = status.localStats.codec,
                    implementation = status.localStats.encoder,
                    hardware = status.localStats.hardware,
                    compact = true,
                    modifier = Modifier.align(Alignment.TopStart).padding(6.dp),
                )
            }
        }

        // Top overlay header + optional Stats Drawer
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .align(Alignment.TopCenter)
                .background(Brush.verticalGradient(listOf(Color(0xCC000000), Color.Transparent)))
                .padding(horizontal = 12.dp, vertical = 10.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Box(
                        modifier = Modifier
                            .size(9.dp)
                            .clip(CircleShape)
                            .background(if (status.state == "reconnecting") Color(0xFFFBBF24) else Color(0xFF34D399)),
                    )
                    Column {
                        Text(status.roomName.ifBlank { "Room" }, color = Color.White, fontWeight = FontWeight.SemiBold, fontSize = 14.sp)
                        Text(
                            "${status.path} · ${participants.size} remote",
                            color = Color(0xAAFFFFFF),
                            fontSize = 11.sp,
                        )
                    }
                }
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    TopPillButton(
                        icon = Icons.Default.GridView,
                        label = if (gridMode) "1:1" else "Grid",
                        active = gridMode,
                        onClick = onToggleGrid,
                    )
                    TopPillButton(
                        icon = Icons.Default.BarChart,
                        label = "Stats",
                        active = showStats,
                        onClick = onToggleStats,
                    )
                }
            }

            if (status.state == "reconnecting") {
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(Color(0xE6F59E0B), RoundedCornerShape(10.dp))
                        .padding(horizontal = 12.dp, vertical = 6.dp),
                ) {
                    Text(
                        "Reconnecting… restoring ${status.path} media",
                        color = Color.Black,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
            }

            if (showStats) {
                StatsDrawer(status, sysMetrics)
            }

            // In 1:1 full-screen mode, place the decoded remote codec/decoder badge
            // cleanly below the header & stats drawer so it is never occluded.
            if (!showGrid && participants.isNotEmpty()) {
                val first = participants.first()
                RuntimeCodecBadge(
                    codec = first.stats.codec,
                    implementation = first.stats.decoder,
                    hardware = first.stats.hardware,
                    remoteEncoderAttr = first.remoteEncoderAttr,
                )
            }
        }

        // Bottom controls (+ remote name pill above controls in 1:1 mode)
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .align(Alignment.BottomCenter),
        ) {
            if (!showGrid && participants.isNotEmpty()) {
                val first = participants.first()
                Box(
                    modifier = Modifier
                        .padding(start = 12.dp, bottom = 6.dp)
                        .background(Color(0x99000000), RoundedCornerShape(6.dp))
                        .padding(horizontal = 8.dp, vertical = 4.dp),
                ) {
                    Text(first.name, color = Color.White, fontSize = 11.sp, maxLines = 1)
                }
            }
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(Brush.verticalGradient(listOf(Color.Transparent, Color(0xE6000000))))
                    .padding(horizontal = 10.dp, vertical = 14.dp),
                horizontalArrangement = Arrangement.SpaceEvenly,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                RoundControlButton(
                    icon = if (micMuted) Icons.Default.MicOff else Icons.Default.Mic,
                    activeAlert = micMuted,
                    onClick = onToggleMic,
                )
                RoundControlButton(
                    icon = if (camMuted) Icons.Default.VideocamOff else Icons.Default.Videocam,
                    activeAlert = camMuted,
                    onClick = onToggleCam,
                )
                RoundControlButton(icon = Icons.Default.Cameraswitch, onClick = onFlipCam)
                RoundControlButton(
                    icon = if (speakerOn) Icons.Default.VolumeUp else Icons.Default.Hearing,
                    onClick = onToggleSpeaker,
                )
                RoundControlButton(icon = Icons.Default.Settings, onClick = onOpenSettings)
                Box(
                    modifier = Modifier
                        .height(48.dp)
                        .width(56.dp)
                        .clip(RoundedCornerShape(16.dp))
                        .background(LeaveRed)
                        .clickable(onClick = onLeave),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(Icons.Default.CallEnd, contentDescription = "Leave", tint = Color.White)
                }
            }
        }
    }
}

@Composable
private fun RemoteParticipantTile(
    participant: ParticipantModel,
    showOverlays: Boolean = true,
    modifier: Modifier = Modifier,
) {
    // Aspect-fit letterboxing is handled directly inside the OpenGL ES 3 shader
    // (`gl_render.rs`) from the very first decoded frame, so the SurfaceView can
    // stay full-bleed without waiting for the 1 s WebRTC stats tick.
    Box(
        modifier = modifier
            .clip(RoundedCornerShape(if (showOverlays) 14.dp else 0.dp))
            .background(Color(0xFF0A0D12)),
        contentAlignment = Alignment.Center,
    ) {
        AndroidView(
            factory = { ctx ->
                SurfaceView(ctx).apply {
                    holder.addCallback(object : SurfaceHolder.Callback {
                        override fun surfaceCreated(holder: SurfaceHolder) {
                            Native.setSurface(participant.id, holder.surface)
                        }
                        override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
                            Native.onSurfaceChanged(participant.id, width, height)
                        }
                        override fun surfaceDestroyed(holder: SurfaceHolder) {
                            Native.setSurface(participant.id, null)
                        }
                    })
                }
            },
            modifier = Modifier.fillMaxSize(),
        )

        if (showOverlays) {
            RuntimeCodecBadge(
                codec = participant.stats.codec,
                implementation = participant.stats.decoder,
                hardware = participant.stats.hardware,
                remoteEncoderAttr = participant.remoteEncoderAttr,
                modifier = Modifier.align(Alignment.TopStart).padding(10.dp),
            )

            Box(
                modifier = Modifier
                    .align(Alignment.BottomStart)
                    .padding(10.dp)
                    .background(Color(0x88000000), RoundedCornerShape(6.dp))
                    .padding(horizontal = 8.dp, vertical = 3.dp),
            ) {
                Text(participant.name, color = Color.White, fontSize = 11.sp, maxLines = 1)
            }
        }
    }
}

@Composable
private fun LocalPipPreview(
    camMuted: Boolean,
    onBindPipPreview: (PreviewView) -> Unit,
    modifier: Modifier = Modifier,
) {
    if (camMuted) {
        Box(modifier = modifier, contentAlignment = Alignment.Center) {
            Icon(Icons.Default.VideocamOff, contentDescription = "Camera off", tint = MutedText)
        }
    } else {
        AndroidView(
            factory = { ctx ->
                PreviewView(ctx).apply {
                    scaleType = PreviewView.ScaleType.FILL_CENTER
                    implementationMode = PreviewView.ImplementationMode.COMPATIBLE
                    clipToOutline = true
                    onBindPipPreview(this)
                }
            },
            update = { pv -> onBindPipPreview(pv) },
            modifier = modifier,
        )
    }
}

@Composable
private fun StatsDrawer(status: CallStatusModel, sys: SystemMetrics) {
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .background(Color(0xBF000000), RoundedCornerShape(12.dp))
            .border(1.dp, CardBorder, RoundedCornerShape(12.dp))
            .padding(horizontal = 10.dp, vertical = 8.dp),
        verticalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        status.participants.forEach { p ->
            val st = p.stats
            Text(
                String.format(
                    Locale.US,
                    "IN %-10s %s/%s %d×%d %.1ffps %.2fMbps dec %.1fms buf %.0fms lost %d frz %d",
                    p.name.take(10),
                    st.codec.ifBlank { "-" },
                    st.decoder.ifBlank { "-" },
                    st.width,
                    st.height,
                    st.fps,
                    st.mbps,
                    st.decodeMs,
                    st.jitterBufferMs,
                    st.lost,
                    st.freezes,
                ),
                fontFamily = FontFamily.Monospace,
                fontSize = 10.sp,
                color = Color(0xFFBAE6FD),
            )
        }
        val out = status.localStats
        if (!status.canPublish) {
            Text(
                "OUT disabled (receive-only token)",
                fontFamily = FontFamily.Monospace,
                fontSize = 10.sp,
                color = Color(0xFFFCD34D),
            )
        } else {
            Text(
                String.format(
                    Locale.US,
                    "OUT %s/%s %d×%d %.1ffps %.2fMbps enc %.1fms (%s)",
                    out.codec.ifBlank { "-" },
                    out.encoder.ifBlank { "-" },
                    out.width,
                    out.height,
                    out.fps,
                    out.mbps,
                    out.encodeMs,
                    out.qualityLimit.ifBlank { "none" },
                ),
                fontFamily = FontFamily.Monospace,
                fontSize = 10.sp,
                color = Color(0xFFA7F3D0),
            )
        }
        Text(
            String.format(
                Locale.US,
                "CPU app %.0f%% (%.0f%% of %dc) · thermal: %s",
                sys.appCpuOneCorePct,
                sys.appCpuDevicePct,
                sys.cores,
                sys.thermalLabel,
            ),
            fontFamily = FontFamily.Monospace,
            fontSize = 10.sp,
            color = Color(0xFFE5E7EB),
        )
    }
}

@Composable
private fun TopPillButton(icon: ImageVector, label: String, active: Boolean, onClick: () -> Unit) {
    Row(
        modifier = Modifier
            .height(32.dp)
            .clip(RoundedCornerShape(8.dp))
            .background(if (active) AccentBlue else Color(0x88000000))
            .border(1.dp, if (active) Color(0xFF60A5FA) else CardBorder, RoundedCornerShape(8.dp))
            .clickable(onClick = onClick)
            .padding(horizontal = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Icon(icon, contentDescription = label, tint = Color.White, modifier = Modifier.size(15.dp))
        Text(label, color = Color.White, fontSize = 11.sp, fontWeight = FontWeight.Medium)
    }
}

@Composable
private fun RoundIconButton(icon: ImageVector, description: String, onClick: () -> Unit) {
    Box(
        modifier = Modifier
            .size(38.dp)
            .clip(CircleShape)
            .background(Color(0x88000000))
            .clickable(onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Icon(icon, contentDescription = description, tint = Color.White, modifier = Modifier.size(19.dp))
    }
}

@Composable
private fun RoundControlButton(
    icon: ImageVector,
    activeAlert: Boolean = false,
    onClick: () -> Unit,
) {
    Box(
        modifier = Modifier
            .size(48.dp)
            .clip(CircleShape)
            .background(if (activeAlert) LeaveRed else Color(0x28FFFFFF))
            .border(1.dp, Color(0x24FFFFFF), CircleShape)
            .clickable(onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Icon(icon, contentDescription = null, tint = Color.White, modifier = Modifier.size(20.dp))
    }
}
