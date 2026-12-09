package org.mlm.miniter.ui.components.preview

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.wrapContentSize
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Fill
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import org.mlm.miniter.editor.model.RustTextAlignment
import org.mlm.miniter.editor.model.RustTextStyleSnapshot
import org.mlm.miniter.platform.PlatformFileSystem
import org.mlm.miniter.rust.RustCoreSession

/**
 * Overlay text drawn from outlines shaped by the Rust text stack.
 *
 * Shaping (kerning, ligatures, marks, bidi, font fallback, the project's own
 * font files) happens in Rust, exactly as the exporter's text is shaped, and the
 * glyph outlines arrive as a compact command stream this draws as paths. A
 * Compose `Text` cannot do that: no font files, no kerning, a different
 * rasterizer, so it would not match the export.
 *
 * Wire format (little-endian), from `preview_text::shape_text`:
 * `[min_x f32][min_y f32][max_x f32][max_y f32][count u32]` then per command
 * `[tag u8][f32 x][f32 y]`, y-down, px, origin at the first line's baseline start.
 */
private const val TAG_CLOSE = 0
private const val TAG_MOVE = 1
private const val TAG_LINE = 2
private const val TAG_QUAD = 3
private const val TAG_CUBIC = 4

private const val HEADER_BYTES = 20
private const val COMMAND_BYTES = 25

/** One shaped text block: its bounds, and the glyph outlines inside them. */
class ShapedOutline private constructor(
    val minX: Float,
    val minY: Float,
    val maxX: Float,
    val maxY: Float,
    private val commands: ByteArray,
) {
    val boundsWidth: Float get() = maxX - minX
    val boundsHeight: Float get() = maxY - minY

    /** Parsed once: the command stream is immutable, and a draw runs per frame. */
    private val path: Path by lazy(LazyThreadSafetyMode.NONE) { parsePath() }

    private fun parsePath(): Path {
        val path = Path()
        var at = 0
        while (at + COMMAND_BYTES <= commands.size) {
            when (commands[at].toInt()) {
                TAG_MOVE -> path.moveTo(commands.f32(at + 1), commands.f32(at + 5))
                TAG_LINE -> path.lineTo(commands.f32(at + 1), commands.f32(at + 5))
                TAG_QUAD -> path.quadraticBezierTo(
                    commands.f32(at + 1),
                    commands.f32(at + 5),
                    commands.f32(at + 9),
                    commands.f32(at + 13),
                )
                TAG_CUBIC -> path.cubicTo(
                    commands.f32(at + 1),
                    commands.f32(at + 5),
                    commands.f32(at + 9),
                    commands.f32(at + 13),
                    commands.f32(at + 17),
                    commands.f32(at + 21),
                )
                TAG_CLOSE -> path.close()
            }
            at += COMMAND_BYTES
        }
        return path
    }

    companion object {
        fun parse(stream: ByteArray): ShapedOutline? {
            if (stream.size < HEADER_BYTES) return null
            val commands = stream.size - HEADER_BYTES
            if (commands % COMMAND_BYTES != 0) return null
            return ShapedOutline(
                minX = stream.f32(0),
                minY = stream.f32(4),
                maxX = stream.f32(8),
                maxY = stream.f32(12),
                commands = stream.copyOfRange(HEADER_BYTES, stream.size),
            )
        }
    }

    /** The outline, shifted to [origin]. A fresh path per draw: one shared
     *  instance would be rewritten by every overlay drawing in the same frame. */
    fun pathAt(origin: Offset): Path = Path().apply { addPath(path, origin) }
}

private fun ByteArray.f32(at: Int): Float = Float.fromBits(
    (this[at].toInt() and 0xFF) or
        ((this[at + 1].toInt() and 0xFF) shl 8) or
        ((this[at + 2].toInt() and 0xFF) shl 16) or
        ((this[at + 3].toInt() and 0xFF) shl 24)
)

/** ARGB hex as the domain writes it: `AARRGGBB`, `RRGGBBAA`, `#RGB`, `#RRGGBBAA`. */
fun parseArgbColor(argb: String?, fallback: Color? = null): Color? {
    val hex = argb?.trim().orEmpty().removePrefix("#")
    val digits = when {
        hex.length == 3 || hex.length == 4 -> hex.map { "$it$it" }.joinToString("")
        else -> hex
    }
    val channels: List<Int> = when (digits.length) {
        6 -> listOf(255, digits.hex(0), digits.hex(2), digits.hex(4))
        8 -> listOf(digits.hex(0), digits.hex(2), digits.hex(4), digits.hex(6))
        else -> return fallback
    }
    if (channels.any { it < 0 }) return fallback
    return Color(
        red = channels[1] / 255f,
        green = channels[2] / 255f,
        blue = channels[3] / 255f,
        alpha = channels[0] / 255f,
    )
}

private fun String.hex(from: Int): Int =
    substring(from, from + 2).toIntOrNull(16) ?: -1

/** Pixels per project pixel, so overlay glyphs track the project, not the panel. */
fun overlayScaleFor(projectHeight: Int, contentHeight: Float): Float =
    if (projectHeight > 0) contentHeight / projectHeight else 1f

/** Whether a family is a font file path the platform cannot load on its own. */
fun fontFamilyIsPath(fontFamily: String): Boolean =
    fontFamily.contains('/') || fontFamily.contains('\\')

/**
 * The family Rust shapes with: the project's font file's registered alias, or
 * the family name as written. A failed registration yields null, and shaping
 * falls back to the host's default face rather than dropping the text.
 */
@Composable
fun rememberFontAlias(session: RustCoreSession, fontFamily: String): String? {
    if (!fontFamilyIsPath(fontFamily)) return fontFamily
    val cache = remember { mutableStateMapOf<String, String?>() }
    var alias by remember(fontFamily) { mutableStateOf(cache[fontFamily]) }
    LaunchedEffect(fontFamily) {
        if (!cache.containsKey(fontFamily)) {
            val registered = runCatching {
                val bytes = PlatformFileSystem.readBytes(fontFamily)
                if (bytes.isEmpty()) null else session.registerPreviewFont(bytes)
            }.getOrNull()
            cache[fontFamily] = registered
            alias = registered
        }
    }
    return alias
}

/** Remember the shaped block for this text, style and size. */
@Composable
fun rememberShapedOutline(
    text: String,
    style: RustTextStyleSnapshot,
    scalePx: Float,
    session: RustCoreSession?,
): ShapedOutline? {
    val size = style.fontSize.coerceAtLeast(1f) * scalePx
    val align = style.alignment
    var stream by remember(text, style.fontFamily, size, style.bold, style.italic, align) {
        mutableStateOf<ByteArray?>(null)
    }
    val alias = if (session != null) rememberFontAlias(session, style.fontFamily) else style.fontFamily
    LaunchedEffect(text, style.fontFamily, size, style.bold, style.italic, align, alias, session) {
        stream = session?.shapePreviewText(text, alias, size, style.bold, style.italic, align.code)
    }
    return stream?.let { ShapedOutline.parse(it) }
}

private val RustTextAlignment.code: Int
    get() = when (this) {
        RustTextAlignment.Left -> 0
        RustTextAlignment.Center -> 1
        RustTextAlignment.Right -> 2
    }

/**
 * A text overlay: shaped outlines, drawn where the style puts them, with the
 * drag gesture still hitting this box. `interactionOnly` keeps the box for
 * gestures while the composite draws the words.
 */
@Composable
fun ShapedTextOverlay(
    text: String,
    style: RustTextStyleSnapshot,
    scalePx: Float,
    session: RustCoreSession?,
    modifier: Modifier = Modifier,
    selected: Boolean = false,
    interactionOnly: Boolean = false,
) {
    val outline = rememberShapedOutline(text, style, scalePx, session)
    val align = style.alignment
    val fill = if (interactionOnly) {
        Color.Transparent
    } else {
        parseArgbColor(style.color, Color.White) ?: Color.White
    }
    val stroke = if (interactionOnly) null else parseArgbColor(style.outlineColor)
    // In composite mode the Rust frame already carries the plate and the
    // glyphs; painting this box's background again would cover them with
    // an opaque rectangle (only glyph parts outside this box peeked out).
    val background = if (interactionOnly) Color.Transparent
        else parseArgbColor(style.backgroundColor, Color.Transparent)

    Box(
        modifier = modifier
            .wrapContentSize(Alignment.TopStart)
            .background(background ?: Color.Transparent)
            .then(
                if (selected) Modifier.border(1.dp, Color.White.copy(alpha = 0.5f)) else Modifier
            ),
    ) {
        if (outline != null) {
            val density = LocalDensity.current
            val width = with(density) { outline.boundsWidth.toDp().coerceAtLeast(1.dp) }
            val height = with(density) { outline.boundsHeight.toDp().coerceAtLeast(1.dp) }
            Canvas(modifier = Modifier.size(width, height)) {
                // The stream's origin is the first baseline; the block's bounds
                // start at their top-left, so shift by (-minX, -minY). The X
                // shift matters for italic/leading glyphs whose minX is
                // negative (glyphs otherwise spill left of the background).
                val origin = Offset(-outline.minX, -outline.minY)
                drawGlyphs(outline, fill, stroke, style.outlineWidth * scalePx, style.shadow, origin, style.bold, size.height)
            }
        } else {
            // No shaped outline yet (or a font Rust could not load): keep this
            // block's footprint so the gesture still has a target, and draw
            // the text plainly — an invisible fallback hides shaping failures
            // completely, which is how the units bug presented (no text at all).
            Text(
                text = text,
                color = fill,
                fontSize = (style.fontSize.coerceAtLeast(1f) * scalePx).sp,
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}

/** Fill, outline stroke and shadow: extra strokes of the same glyph outlines. */
private fun DrawScope.drawGlyphs(
    outline: ShapedOutline,
    fill: Color,
    outlineColor: Color?,
    outlineWidth: Float,
    shadow: Boolean,
    origin: Offset,
    bold: Boolean = false,
    fontSizePx: Float = 0f,
) {
    if (shadow) {
        drawPath(
            outline.pathAt(Offset(origin.x + 1f, origin.y + 2f)),
            Color.Black.copy(alpha = 0.55f),
            style = Fill,
        )
    }
    if (outlineColor != null && outlineWidth > 0.3f) {
        drawPath(outline.pathAt(origin), outlineColor, style = Stroke(width = maxOf(1f, outlineWidth)))
    }
    if (bold && fontSizePx > 0f) {
        // Faux bold backstop: the shaped face may be regular-only (bundled
        // font), in which case a fill-colored stroke fattens the glyphs.
        drawPath(outline.pathAt(origin), fill, style = Stroke(width = fontSizePx * 0.05f))
    }
    drawPath(outline.pathAt(origin), fill, style = Fill)
}

/** A burned-in subtitle line at the bottom of the frame. */
@Composable
fun ShapedSubtitleOverlay(
    text: String,
    scalePx: Float,
    session: RustCoreSession?,
    modifier: Modifier = Modifier,
    interactionOnly: Boolean = false,
) {
    ShapedTextOverlay(
        text = text,
        style = RustTextStyleSnapshot(
            fontFamily = "sans-serif",
            fontSize = 34f,
            color = "FFFFFFFF",
            backgroundColor = null,
            alignment = RustTextAlignment.Center,
            positionX = 0.5f,
            positionY = 0.92f,
            outlineColor = "FF000000",
            outlineWidth = 4f,
            shadow = true,
            bold = false,
            italic = false,
            curveRadius = 0f,
        ),
        scalePx = scalePx,
        session = session,
        modifier = modifier,
        interactionOnly = interactionOnly,
    )
}

/** Panel-pixel anchor for a normalised overlay position, centred on its box. */
fun overlayAnchorOffset(
    normalizedX: Float,
    normalizedY: Float,
    contentArea: Rect,
    contentWidth: Float,
    contentHeight: Float,
    boxWidth: Float,
    boxHeight: Float,
    alignment: RustTextAlignment,
): Offset {
    val anchorX = normalizedX * contentWidth + contentArea.left
    val anchorY = normalizedY * contentHeight + contentArea.top
    val shift = when (alignment) {
        RustTextAlignment.Left -> 0f
        RustTextAlignment.Center -> -boxWidth / 2f
        RustTextAlignment.Right -> -boxWidth
    }
    return Offset(anchorX + shift, anchorY - boxHeight / 2f)
}

fun subtitleAnchorOffset(
    contentArea: Rect,
    contentWidth: Float,
    contentHeight: Float,
    boxWidth: Float,
    boxHeight: Float,
): Offset = overlayAnchorOffset(
    normalizedX = 0.5f,
    normalizedY = 0.92f,
    contentArea = contentArea,
    contentWidth = contentWidth,
    contentHeight = contentHeight,
    boxWidth = boxWidth,
    boxHeight = boxHeight,
    alignment = RustTextAlignment.Center,
)