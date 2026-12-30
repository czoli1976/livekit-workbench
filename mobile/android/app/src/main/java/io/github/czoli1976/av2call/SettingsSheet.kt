package io.github.czoli1976.av2call

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Checkbox
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Slider
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import java.util.Locale

private val SheetBg = Color(0xFF101318)
private val CardBg = Color(0xFF181C23)
private val CardBorder = Color(0x1FFFFFFF)
private val AccentBlue = Color(0xFF2563EB)
private val MutedText = Color(0x99FFFFFF)
private val WarnText = Color(0xFFFCD34D)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SettingsSheet(
    settings: CallSettings,
    caps: DeviceCaps,
    performanceSupport: PerformanceSupport?,
    inCall: Boolean,
    onChange: (CallSettings) -> Unit,
    onApplyLive: () -> Unit,
    onDismiss: () -> Unit,
) {
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val av2Selected = settings.codec == "av2"
    val routedLocked = av2Selected && settings.path == VideoPath.ROUTED

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = SheetBg,
        contentColor = Color.White,
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 16.dp)
                .padding(bottom = 28.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("Call Settings", fontSize = 18.sp, fontWeight = FontWeight.SemiBold, color = Color.White)
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    if (inCall) {
                        TextButton(onClick = { onApplyLive(); onDismiss() }) {
                            Text("Apply live", color = Color(0xFF60A5FA), fontWeight = FontWeight.SemiBold)
                        }
                    }
                    TextButton(onClick = onDismiss) {
                        Text("Done", color = MutedText)
                    }
                }
            }

            SectionTitle("Video PublishConfig")
            CardBox {
                FieldLabel("Codec (supported by this build)")
                val codecOptions = listOf(
                    "vp8" to "VP8",
                    "vp9" to "VP9",
                    "av1" to "AV1",
                    "av2" to "AV2",
                    "h264" to "H.264",
                    "h265" to "H.265",
                )
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    codecOptions.chunked(3).forEach { row ->
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            row.forEach { (id, label) ->
                                val supported = caps.supportsCodec(id) || (id == "av2" && caps.hasAv2Decode)
                                val selected = settings.codec == id
                                val badge = if (id == "av2" && !caps.hasAv2Encode) " (RX)" else ""
                                ChipButton(
                                    label = "$label$badge",
                                    selected = selected,
                                    enabled = supported,
                                    modifier = Modifier.weight(1f),
                                    onClick = {
                                        val next = settings.copy(codec = id)
                                        val adjusted = if (id == "av2") {
                                            next.copy(width = 640, height = 360, fps = 30, av2Preset = 13)
                                        } else next
                                        onChange(adjusted.sanitized())
                                    },
                                )
                            }
                        }
                    }
                }

                Spacer(Modifier.height(10.dp))
                FieldLabel("Encoder")
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    EncoderChoice.entries.forEach { enc ->
                        ChipButton(
                            label = enc.label,
                            selected = settings.encoder == enc,
                            modifier = Modifier.weight(1f),
                            onClick = { onChange(settings.copy(encoder = enc)) },
                        )
                    }
                }

                Spacer(Modifier.height(10.dp))
                FieldLabel("Resolution")
                val sizes = listOf(Triple(640, 360, "360p"), Triple(960, 540, "540p"), Triple(1280, 720, "720p"))
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    sizes.forEach { (w, h, lbl) ->
                        ChipButton(
                            label = "${w}×${h} ($lbl)",
                            selected = settings.width == w && settings.height == h,
                            modifier = Modifier.weight(1f),
                            onClick = { onChange(settings.copy(width = w, height = h)) },
                        )
                    }
                }

                Spacer(Modifier.height(10.dp))
                FieldLabel("Frame rate")
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    listOf(15, 24, 30, 60).forEach { f ->
                        ChipButton(
                            label = "$f fps",
                            selected = settings.fps == f,
                            modifier = Modifier.weight(1f),
                            onClick = { onChange(settings.copy(fps = f)) },
                        )
                    }
                }

                Spacer(Modifier.height(10.dp))
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                    FieldLabel("Video bitrate cap")
                    Text(
                        String.format(Locale.US, "%.1f Mbps", settings.bitrateMbps),
                        fontFamily = FontFamily.Monospace,
                        fontSize = 12.sp,
                        color = Color.White,
                    )
                }
                Slider(
                    value = settings.bitrateMbps.toFloat(),
                    onValueChange = { onChange(settings.copy(bitrateMbps = (it * 10).toInt() / 10.0)) },
                    valueRange = 0.2f..4.0f,
                )

                FieldLabel("When bandwidth is short")
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    DegradationChoice.entries.forEach { d ->
                        ChipButton(
                            label = d.label,
                            selected = settings.degradation == d,
                            modifier = Modifier.weight(1f),
                            onClick = { onChange(settings.copy(degradation = d)) },
                        )
                    }
                }

                Spacer(Modifier.height(10.dp))
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                    FieldLabel("Layers")
                    if (av2Selected) {
                        Text("AV2: Single only", fontSize = 11.sp, color = WarnText)
                    }
                }
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    LayeringChoice.entries.forEach { l ->
                        val enabled = !av2Selected || l == LayeringChoice.SINGLE
                        ChipButton(
                            label = l.label,
                            selected = settings.layering == l,
                            enabled = enabled,
                            modifier = Modifier.weight(1f),
                            onClick = { onChange(settings.copy(layering = l).sanitized()) },
                        )
                    }
                }
                if (!av2Selected && settings.layering == LayeringChoice.SVC) {
                    Spacer(Modifier.height(8.dp))
                    FieldLabel("SVC scalability mode")
                    Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                        listOf("L1T2", "L1T3", "L2T2_KEY", "L3T3_KEY").forEach { mode ->
                            ChipButton(
                                label = mode,
                                selected = settings.svcMode == mode,
                                modifier = Modifier.weight(1f),
                                onClick = { onChange(settings.copy(svcMode = mode)) },
                            )
                        }
                    }
                }
            }

            SectionTitle("AV2 Options (av2.rs)")
            CardBox {
                FieldLabel("AV2 path")
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    VideoPath.entries.forEach { p ->
                        ChipButton(
                            label = p.label,
                            selected = settings.path == p,
                            modifier = Modifier.weight(1f),
                            onClick = { onChange(settings.copy(path = p).sanitized()) },
                        )
                    }
                }

                Spacer(Modifier.height(10.dp))
                FieldLabel("Preset (0 = Auto, 13 = fastest)")
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    listOf(0, 7, 8, 9, 10, 11, 12, 13).forEach { p ->
                        ChipButton(
                            label = if (p == 0) "Auto" else "$p",
                            selected = settings.av2Preset == p,
                            modifier = Modifier.weight(1f),
                            onClick = { onChange(settings.copy(av2Preset = p)) },
                        )
                    }
                }

                Spacer(Modifier.height(10.dp))
                FieldLabel("Threads")
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    listOf(0, 3, 4, 6, 8).forEach { t ->
                        ChipButton(
                            label = if (t == 0) "Auto" else "$t",
                            selected = settings.av2Threads == t,
                            modifier = Modifier.weight(1f),
                            onClick = { onChange(settings.copy(av2Threads = t)) },
                        )
                    }
                }

                Spacer(Modifier.height(10.dp))
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                    FieldLabel("Frame structure")
                    if (routedLocked) {
                        Text("Routed: Flat only", fontSize = 11.sp, color = WarnText)
                    }
                }
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Av2Profile.entries.forEach { prof ->
                        val enabled = !routedLocked || prof == Av2Profile.FLAT
                        ChipButton(
                            label = prof.label,
                            selected = settings.av2Profile == prof,
                            enabled = enabled,
                            modifier = Modifier.fillMaxWidth(),
                            onClick = { onChange(settings.copy(av2Profile = prof).sanitized()) },
                        )
                    }
                }
                if (!caps.hasAv2Encode) {
                    Spacer(Modifier.height(6.dp))
                    Text(
                        "AV2 decode (dav2d) is active; AV2 send activates when libsvtav2.so is bundled.",
                        fontSize = 11.sp,
                        color = WarnText,
                    )
                }
            }

            SectionTitle("Audio (AudioConfig)")
            CardBox {
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                    FieldLabel("Opus bitrate")
                    Text("${settings.audioBitrateKbps} kbps", fontFamily = FontFamily.Monospace, fontSize = 12.sp)
                }
                Slider(
                    value = settings.audioBitrateKbps.toFloat(),
                    onValueChange = { onChange(settings.copy(audioBitrateKbps = (it / 8).toInt() * 8)) },
                    valueRange = 16f..96f,
                )
                ToggleRow("DTX (silence suppression)", settings.audioDtx) {
                    onChange(settings.copy(audioDtx = it))
                }
                ToggleRow("Redundancy (RED)", settings.audioRed) {
                    onChange(settings.copy(audioRed = it))
                }
                ToggleRow("Echo cancellation", settings.audioEchoCancellation) {
                    onChange(settings.copy(audioEchoCancellation = it))
                }
                ToggleRow("Noise suppression", settings.audioNoiseSuppression) {
                    onChange(settings.copy(audioNoiseSuppression = it))
                }
                ToggleRow("Auto gain control", settings.audioAutoGain) {
                    onChange(settings.copy(audioAutoGain = it))
                }
            }

            PerformanceSection(settings, performanceSupport, onChange)
        }
    }
}

@Composable
private fun SectionTitle(text: String) {
    Text(
        text = text.uppercase(),
        fontSize = 11.sp,
        fontWeight = FontWeight.SemiBold,
        letterSpacing = 0.8.sp,
        color = Color(0x88FFFFFF),
        modifier = Modifier.padding(start = 2.dp),
    )
}

@Composable
private fun CardBox(content: @Composable () -> Unit) {
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .background(CardBg, RoundedCornerShape(16.dp))
            .border(1.dp, CardBorder, RoundedCornerShape(16.dp))
            .padding(14.dp),
    ) { content() }
}

@Composable
private fun FieldLabel(text: String) {
    Text(text, fontSize = 12.sp, color = MutedText, modifier = Modifier.padding(bottom = 6.dp))
}

@Composable
private fun ChipButton(
    label: String,
    selected: Boolean,
    enabled: Boolean = true,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    val bg = when {
        !enabled -> Color(0xFF14171D)
        selected -> AccentBlue
        else -> Color(0xFF101318)
    }
    val border = when {
        selected -> Color(0xFF60A5FA)
        else -> CardBorder
    }
    val fg = when {
        !enabled -> Color(0x44FFFFFF)
        selected -> Color.White
        else -> Color(0xCCFFFFFF)
    }
    Box(
        modifier = modifier
            .height(34.dp)
            .background(bg, RoundedCornerShape(9.dp))
            .border(1.dp, border, RoundedCornerShape(9.dp))
            .clickable(enabled = enabled, onClick = onClick)
            .padding(horizontal = 4.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(label, fontSize = 11.sp, fontWeight = FontWeight.Medium, color = fg, maxLines = 1)
    }
}

@Composable
private fun PerformanceSection(
    settings: CallSettings,
    support: PerformanceSupport?,
    onChange: (CallSettings) -> Unit,
) {
    var open by remember { mutableStateOf(false) }
    TextButton(onClick = { open = !open }) {
        Text(if (open) "Advanced: performance ▲" else "Advanced: performance ▼", color = Color(0xFF60A5FA))
    }
    if (!open) return
    CardBox {
        FieldLabel("Android's performance functions. Changes count from the next call.")
        if (support == null) {
            Text("Checking what this phone supports…", fontSize = 11.sp, color = MutedText)
            return@CardBox
        }
        val chosen = settings.performance
        val available = support.available
        ToggleRow(
            "All functions",
            checked = available.isNotEmpty() && chosen.containsAll(available),
            note = "Turns on every function in this list that the phone supports",
            enabled = available.isNotEmpty(),
        ) { on ->
            onChange(settings.copy(performance = if (on) available else emptySet()))
        }
        PerformanceFunction.entries.forEach { function ->
            val unsupported = support.whyNot(function)
            val waits = function.needsFrameTimes && PerformanceFunction.FRAME_TIMES !in chosen
            val usable = unsupported == null && !waits
            ToggleRow(
                function.label,
                checked = function in chosen && usable,
                note = if (unsupported == null && waits) "Turn on Frame times first" else function.note,
                enabled = usable,
                unsupported = unsupported,
            ) { on ->
                onChange(settings.copy(performance = chosen.with(function, on)))
            }
        }
        Spacer(Modifier.height(10.dp))
        val noHeat = support.whyNot(PerformanceFunction.HEAT_READING)
        ToggleRow(
            "Send half the frames when hot",
            checked = settings.easeWhenHot && noHeat == null,
            note = "Lowers the frame rate. All functions does not turn this on",
            enabled = noHeat == null,
            unsupported = noHeat,
        ) {
            onChange(settings.copy(easeWhenHot = it))
        }
    }
}

@Composable
private fun ToggleRow(
    label: String,
    checked: Boolean,
    note: String? = null,
    enabled: Boolean = true,
    unsupported: String? = null,
    onCheckedChange: (Boolean) -> Unit,
) {
    var explain by remember { mutableStateOf(false) }
    if (explain && unsupported != null) {
        AlertDialog(
            onDismissRequest = { explain = false },
            confirmButton = { TextButton(onClick = { explain = false }) { Text("OK") } },
            title = { Text("Not supported") },
            text = { Text("$label: $unsupported") },
        )
    }
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clickable(enabled = enabled) { onCheckedChange(!checked) }
            .padding(vertical = 2.dp),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(label, fontSize = 13.sp, color = if (enabled) Color(0xDDFFFFFF) else Color(0x66FFFFFF))
            if (note != null) Text(note, fontSize = 11.sp, color = MutedText)
        }
        if (unsupported != null) {
            TextButton(
                onClick = { explain = true },
                modifier = Modifier.semantics { contentDescription = "Why $label is not supported" },
            ) {
                Text("!", fontSize = 18.sp, fontWeight = FontWeight.Bold, color = WarnText)
            }
        }
        Checkbox(checked = checked, enabled = enabled, onCheckedChange = onCheckedChange)
    }
}
