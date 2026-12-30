package io.github.czoli1976.av2call

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.caverock.androidsvg.SVG
import java.util.concurrent.ConcurrentHashMap

/**
 * Loads official unmodified SVG logos bundled in assets/ (`av2-logo.svg` from
 * AOMedia and `dav1d_logo.svg` from VideoLAN) without recoloring or warping.
 */
object OfficialLogos {
    private val cache = ConcurrentHashMap<String, ImageBitmap>()

    fun load(context: Context, assetName: String, targetHeightPx: Int): ImageBitmap? {
        val key = "$assetName@$targetHeightPx"
        cache[key]?.let { return it }
        return runCatching {
            val svg = context.assets.open(assetName).use { SVG.getFromInputStream(it) }
            val vb = svg.documentViewBox
            val aspect = if (vb != null && vb.height() > 0f) {
                vb.width() / vb.height()
            } else {
                val w = svg.documentWidth
                val h = svg.documentHeight
                if (w > 0f && h > 0f) w / h else 1.8f
            }
            val hPx = targetHeightPx.coerceAtLeast(16)
            val wPx = (hPx * aspect).toInt().coerceAtLeast(16)
            val bmp = Bitmap.createBitmap(wPx, hPx, Bitmap.Config.ARGB_8888)
            val canvas = Canvas(bmp)
            svg.setDocumentWidth(wPx.toFloat())
            svg.setDocumentHeight(hPx.toFloat())
            svg.renderToCanvas(canvas)
            bmp.asImageBitmap().also { cache[key] = it }
        }.getOrNull()
    }
}

private val BadgeHeight = 24.dp
private val CompactBadgeHeight = 20.dp
private val BadgeShape = RoundedCornerShape(6.dp)
private val CompactBadgeShape = RoundedCornerShape(5.dp)
private val DarkPlate = Color(0xFF14171D)
private val DarkBorder = Color(0x33FFFFFF)

@Composable
private fun TextPlate(
    text: String,
    compact: Boolean = false,
    accentBorder: Color = DarkBorder,
    textColor: Color = Color(0xFFF4F6FA),
) {
    val shape = if (compact) CompactBadgeShape else BadgeShape
    Box(
        modifier = Modifier
            .height(if (compact) CompactBadgeHeight else BadgeHeight)
            .background(DarkPlate, shape)
            .border(1.dp, accentBorder, shape)
            .padding(horizontal = if (compact) 5.dp else 7.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = text,
            color = textColor,
            fontSize = if (compact) 10.sp else 11.sp,
            fontWeight = FontWeight.Bold,
            maxLines = 1,
        )
    }
}

@Composable
private fun OfficialSvgPlate(assetName: String, contentDescription: String, compact: Boolean = false) {
    val ctx = LocalContext.current
    val bmp = remember(assetName) { OfficialLogos.load(ctx, assetName, 54) }
    val shape = if (compact) CompactBadgeShape else BadgeShape
    if (bmp != null) {
        Box(
            modifier = Modifier
                .height(if (compact) CompactBadgeHeight else BadgeHeight)
                .background(Color.White, shape)
                .padding(horizontal = if (compact) 5.dp else 6.dp, vertical = if (compact) 2.dp else 3.dp),
            contentAlignment = Alignment.Center,
        ) {
            Image(
                bitmap = bmp,
                contentDescription = contentDescription,
                contentScale = ContentScale.FillHeight,
                modifier = Modifier.height(if (compact) 14.dp else 17.dp),
            )
        }
    } else {
        TextPlate(contentDescription, compact = compact)
    }
}

/**
 * Runtime codec badge strictly driven by WebRTC stats (never the requested setting).
 * Official AOMedia AV2 and VideoLAN dav1d logos sit unmodified on solid white plates,
 * separate from text badges such as `dav2d` or `SVT-AV2`.
 *
 * When [compact] is true (e.g. narrow 1:1 portrait PiP), plates stack vertically at
 * a slimmer height so both codec and engine plates remain legible without clipping.
 */
@Composable
fun RuntimeCodecBadge(
    codec: String,
    implementation: String,
    hardware: Boolean,
    remoteEncoderAttr: String = "",
    compact: Boolean = false,
    modifier: Modifier = Modifier,
) {
    val c = codec.uppercase().replace("VIDEO/", "").trim()
    val impl = implementation.trim()
    val implLower = impl.lowercase()
    val isDav1d = implLower.contains("dav1d")
    val isDav2d = implLower.contains("dav2d")
    val isSvtAv2 = implLower.contains("svt-av2") || implLower.contains("svtav2") ||
        remoteEncoderAttr.lowercase().contains("svt-av2")
    val isAv2 = c.contains("AV2") || isDav2d || isSvtAv2
    val isAv1 = c == "AV1"

    if (c.isBlank() && impl.isBlank()) return

    val content: @Composable () -> Unit = {
        when {
            isAv2 -> {
                OfficialSvgPlate("av2-logo.svg", "AV2", compact = compact)
                if (isDav2d) {
                    TextPlate("dav2d", compact = compact)
                }
                if (isSvtAv2) {
                    TextPlate("SVT-AV2", compact = compact)
                }
                if (!isDav2d && !isSvtAv2 && impl.isNotBlank()) {
                    TextPlate(impl, compact = compact)
                }
            }
            isAv1 && isDav1d -> {
                OfficialSvgPlate("dav1d_logo.svg", "dav1d", compact = compact)
                TextPlate("AV1", compact = compact)
            }
            else -> {
                val base = c.ifBlank { impl }
                TextPlate(base, compact = compact)
                val implPlate = when {
                    impl.isNotBlank() && !impl.equals(base, ignoreCase = true) ->
                        if (hardware) "$impl · HW" else impl
                    hardware -> "HW"
                    else -> ""
                }
                if (implPlate.isNotBlank()) {
                    TextPlate(implPlate, compact = compact)
                }
            }
        }
    }

    if (compact) {
        Column(
            modifier = modifier,
            verticalArrangement = Arrangement.spacedBy(3.dp),
            horizontalAlignment = Alignment.Start,
        ) {
            content()
        }
    } else {
        Row(
            modifier = modifier,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            content()
        }
    }
}
