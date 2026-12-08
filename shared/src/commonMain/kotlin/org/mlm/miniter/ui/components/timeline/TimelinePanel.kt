package org.mlm.miniter.ui.components.timeline

import androidx.compose.foundation.*
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.drag
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.VolumeOff
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.isCtrlPressed
import androidx.compose.ui.input.pointer.isMetaPressed
import androidx.compose.ui.input.pointer.isSecondaryPressed
import androidx.compose.ui.input.pointer.isShiftPressed
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.flow.distinctUntilChanged
import org.mlm.miniter.editor.model.RustAdjustmentClipKind
import org.mlm.miniter.editor.model.RustAudioClipKind
import org.mlm.miniter.editor.model.RustClipSnapshot
import org.mlm.miniter.editor.model.RustExportRangeSnapshot
import org.mlm.miniter.editor.model.RustMarkerSnapshot
import org.mlm.miniter.editor.model.RustProjectSnapshot
import org.mlm.miniter.editor.model.RustSubtitleClipKind
import org.mlm.miniter.editor.model.RustTextClipKind
import org.mlm.miniter.editor.model.RustTrackKind
import org.mlm.miniter.editor.model.RustTrackSnapshot
import org.mlm.miniter.editor.model.RustVideoClipKind
import org.mlm.miniter.editor.model.videoFilters
import org.mlm.miniter.engine.ImageData
import org.mlm.miniter.engine.THUMBNAIL_BUCKET_US
import org.mlm.miniter.engine.ThumbnailKey
import org.mlm.miniter.engine.thumbnailKey
import org.mlm.miniter.engine.toImageBitmap
import org.mlm.miniter.platform.usToMs
import org.mlm.miniter.project.KeyframeParams
import org.mlm.miniter.project.paramDefOrUnknown
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.max
import kotlin.math.round
import kotlin.math.roundToInt

private val TRACK_HEIGHT = 52.dp
private val TRACK_HEADER_WIDTH = 48.dp
private val RULER_HEIGHT = 28.dp
private val TRIM_HANDLE_WIDTH = 12.dp
private val PLAYHEAD_HEAD_SIZE = 10.dp
private val ADD_TRACK_ROW_HEIGHT = 36.dp
private val FILMSTRIP_FRAME_WIDTH = 56.dp
private const val MAX_FILMSTRIP_FRAMES = 6
private const val MIN_TIMELINE_DURATION_MS = 30_000L
private const val TIMELINE_PADDING_MS = 5000L
private const val MARKER_HIT_TOLERANCE_DP = 6f

enum class ClipSelectionMode { Replace, Toggle, Extend }

/**
 * Long-term fix for #14: cap the composable timeline width so deep zoom on
 * long media cannot ask Compose/Skia to lay out a multi-million-dp layer
 * (OOM / native canvas crash on desktop). All position math (clips,
 * playhead, ruler taps, drag deltas, snap, auto-scroll) goes through
 * [xToMs]/[msToX] so content past the cap is clamped to the same space it
 * is drawn in instead of diverging.
 */
private const val MAX_TIMELINE_WIDTH_DP = 200_000f

/** Largest timeline width Compose Constraints can represent: the packed
 *  constraint budget is 31 bits shared with height, so 18 bits for width
 *  leaves 13 bits (8,191px) for any realistic height. The 18-bit tier is
 *  `size < 262,143px`, hence 262,142. Exceeding it throws
 *  `[Can't represent a width ... in Constraints]` at measure time — which
 *  is what a 200,000dp cap does at high density on long media. The dp cap
 *  is this divided by the current density. */
private const val MAX_TIMELINE_WIDTH_PX = 262_142f

private fun cappedTimelineWidthDp(timelineDurationMs: Long, dpPerMs: Float, maxWidthDp: Float): Float =
    (timelineDurationMs.toDouble() * dpPerMs.toDouble()).coerceAtMost(maxWidthDp.toDouble()).toFloat()

/** Visible duration actually laid out (capped), in ms. */
private fun visibleDurationMs(timelineDurationMs: Long, dpPerMs: Float, maxWidthDp: Float): Long =
    (cappedTimelineWidthDp(timelineDurationMs, dpPerMs, maxWidthDp) / dpPerMs).toLong()
        .coerceIn(0L, timelineDurationMs)

/** ms -> x in the capped layout space. */
private fun msToX(ms: Long, dpPerMs: Float, timelineDurationMs: Long, maxWidthDp: Float): Float {
    val visible = visibleDurationMs(timelineDurationMs, dpPerMs, maxWidthDp)
    return (ms.coerceIn(0L, visible).toDouble() * dpPerMs.toDouble()).toFloat()
}

/** x (dp, in the capped layout space) -> ms. */
private fun xToMs(xDp: Float, dpPerMs: Float, timelineDurationMs: Long, maxWidthDp: Float): Long =
    (xDp / dpPerMs).toLong().coerceIn(0L, visibleDurationMs(timelineDurationMs, dpPerMs, maxWidthDp))

@Composable
fun TimelinePanel(
    snapshot: RustProjectSnapshot?,
    playheadMs: Long,
    zoomLevel: Float,
    isPlaying: Boolean = false,
    selectedClipIds: Set<String>,
    snapIndicatorMs: Long?,
    beatMarkersMs: List<Long> = emptyList(),
    markers: List<RustMarkerSnapshot> = emptyList(),
    exportRange: RustExportRangeSnapshot? = null,
    onMarkerAdd: (Long) -> Unit = {},
    onMarkerRemove: (String) -> Unit = {},
    onRangeSetIn: (Long) -> Unit = {},
    onRangeSetOut: (Long) -> Unit = {},
    onRangeClear: () -> Unit = {},
    modifier: Modifier = Modifier,
    onPlayheadChange: (Long) -> Unit,
    onClipSelected: (String?, ClipSelectionMode) -> Unit,
    onBeginEdit: () -> Unit,
    onClipMoveAbsolute: (clipId: String, absoluteStartMs: Long) -> Unit,
    onClipMoveToTrack: (clipId: String, fromTrackId: String, toTrackId: String) -> Unit,
    onSelectionMoveToTrack: (anchorClipId: String, toTrackId: String) -> Unit,
    onCommitEdit: () -> Unit,
    onCancelEdit: () -> Unit,
    onClipTrimStartAbsolute: (clipId: String, newStartMs: Long) -> Unit,
    onClipTrimEndAbsolute: (clipId: String, newEndMs: Long) -> Unit,
    onToggleMute: (String) -> Unit,
    onToggleSolo: (String) -> Unit = {},
    onToggleLock: (String) -> Unit,
    onAddTrack: (RustTrackKind) -> Unit,
    onRemoveTrack: (String) -> Unit,
    onMoveTrackUp: (String) -> Unit = {},
    onMoveTrackDown: (String) -> Unit = {},
    onSnapPosition: (Long, Set<String>) -> Long,
    onClearSnap: () -> Unit = {},
    onSplitClip: (String) -> Unit = {},
    onJoinClip: (String) -> Unit = {},
    onDuplicateClip: (String) -> Unit = {},
    onCopyClip: (String) -> Unit = {},
    onCutClip: (String) -> Unit = {},
    onPaste: () -> Unit = {},
    canPaste: Boolean = false,
    onDeleteClip: (String) -> Unit = {},
    onRippleDeleteClip: (String) -> Unit = {},
    onToggleClipMute: (String) -> Unit = {},
    onSplitAll: () -> Unit = {},
    onCloseGap: (String) -> Unit = {},
    onSlipClip: (String, Boolean) -> Unit = { _, _ -> },
    onSlideClip: (String, Boolean) -> Unit = { _, _ -> },
    onRollClip: (String, Boolean) -> Unit = { _, _ -> },
    waveforms: Map<String, List<Float>> = emptyMap(),
    onNeedWaveform: (String) -> Unit = {},
    thumbnails: Map<ThumbnailKey, ImageData?> = emptyMap(),
    onNeedThumbnail: (ThumbnailKey) -> Unit = {},
) {
    if (snapshot == null) {
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            Text("No project loaded", color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        return
    }

    val tracks = snapshot.timeline.tracks
    val soloActive = tracks.any { it.solo }
    val dpPerMs = max(zoomLevel * 0.1f, 0.01f)
    val density = LocalDensity.current

    val timelineDurationMs = maxOf(
        snapshotTimelineDurationMs(snapshot),
        MIN_TIMELINE_DURATION_MS,
        tracks.flatMap { it.clips }.maxOfOrNull { clipEndMs(it) } ?: 0L,
    ) + TIMELINE_PADDING_MS
    val maxTimelineWidthDp =
        (MAX_TIMELINE_WIDTH_PX / density.density).coerceAtMost(MAX_TIMELINE_WIDTH_DP)
    val totalContentWidthDp = cappedTimelineWidthDp(timelineDurationMs, dpPerMs, maxTimelineWidthDp).dp

    val horizontalScrollState = rememberScrollState()
    var tracksViewportHeightPx by remember { mutableIntStateOf(0) }

    LaunchedEffect(playheadMs, isPlaying) {
        if (!isPlaying) return@LaunchedEffect
        val viewportPx = horizontalScrollState.viewportSize.toFloat()
        if (viewportPx <= 0f) return@LaunchedEffect
        val playheadPx = with(density) { msToX(playheadMs, dpPerMs, timelineDurationMs, maxTimelineWidthDp).dp.toPx() }
        val scrollPx = horizontalScrollState.value.toFloat()
        val margin = viewportPx * 0.2f
        if (playheadPx > scrollPx + viewportPx - margin) {
            horizontalScrollState.scrollTo((playheadPx - viewportPx * 0.3f).toInt().coerceAtLeast(0))
        } else if (playheadPx < scrollPx + margin * 0.5f) {
            horizontalScrollState.scrollTo((playheadPx - margin).toInt().coerceAtLeast(0))
        }
    }

    val playheadColor = MaterialTheme.colorScheme.error
    val snapLineColor = Color.Cyan

    Column(modifier = modifier.fillMaxSize()) {
        TimelineRuler(
            timelineDurationMs = timelineDurationMs,
            dpPerMs = dpPerMs,
            maxTimelineWidthDp = maxTimelineWidthDp,
            playheadMs = playheadMs,
            scrollState = horizontalScrollState,
            beatMarkersMs = beatMarkersMs,
            markers = markers,
            exportRange = exportRange,
            contentEndMs = snapshotTimelineDurationMs(snapshot),
            onTap = { tapDp ->
                onPlayheadChange(xToMs(tapDp, dpPerMs, timelineDurationMs, maxTimelineWidthDp))
            },
            onSeek = onPlayheadChange,
            onMarkerAdd = onMarkerAdd,
            onMarkerRemove = onMarkerRemove,
            onRangeSetIn = onRangeSetIn,
            onRangeSetOut = onRangeSetOut,
            onRangeClear = onRangeClear,
        )

        HorizontalDivider(thickness = 0.5.dp)

        Column(
            modifier = Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState())
                .onSizeChanged { tracksViewportHeightPx = it.height }
        ) {
            tracks.forEachIndexed { trackIndex, track ->
                TrackRow(
                    track = track,
                    allTracks = tracks,
                    dpPerMs = dpPerMs,
                    totalContentWidthDp = totalContentWidthDp,
                    timelineDurationMs = timelineDurationMs,
                    maxTimelineWidthDp = maxTimelineWidthDp,
                    playheadMs = playheadMs,
                    selectedClipIds = selectedClipIds,
                    snapIndicatorMs = snapIndicatorMs,
                    scrollState = horizontalScrollState,
                    canRemove = !(track.kind == RustTrackKind.Video &&
                            tracks.count { it.kind == RustTrackKind.Video } <= 1),
                    canMoveUp = trackIndex > 0,
                    canMoveDown = trackIndex < tracks.lastIndex,
                    soloActive = soloActive,
                    playheadColor = playheadColor,
                    snapLineColor = snapLineColor,
                    onClipSelected = onClipSelected,
                    onBeginEdit = onBeginEdit,
                    onClipMoveAbsolute = onClipMoveAbsolute,
                    onClipMoveToTrack = onClipMoveToTrack,
                    onSelectionMoveToTrack = onSelectionMoveToTrack,
                    onCommitEdit = onCommitEdit,
                    onCancelEdit = onCancelEdit,
                    onClipTrimStartAbsolute = onClipTrimStartAbsolute,
                    onClipTrimEndAbsolute = onClipTrimEndAbsolute,
                    onToggleMute = { onToggleMute(track.id) },
                    onToggleSolo = { onToggleSolo(track.id) },
                    onToggleLock = { onToggleLock(track.id) },
                    onMoveUp = { onMoveTrackUp(track.id) },
                    onMoveDown = { onMoveTrackDown(track.id) },
                    onRemoveTrack = { onRemoveTrack(track.id) },
                    onSnapPosition = onSnapPosition,
                    onClearSnap = onClearSnap,
                    onPlayheadChange = onPlayheadChange,
                    onSplitClip = onSplitClip,
                    onJoinClip = onJoinClip,
                    onDuplicateClip = onDuplicateClip,
                    onCopyClip = onCopyClip,
                    onCutClip = onCutClip,
                    onPaste = onPaste,
                    canPaste = canPaste,
                    onDeleteClip = onDeleteClip,
                    onRippleDeleteClip = onRippleDeleteClip,
                    onToggleClipMute = onToggleClipMute,
                    onSplitAll = onSplitAll,
                    onCloseGap = onCloseGap,
                    onSlipClip = onSlipClip,
                    onSlideClip = onSlideClip,
                    onRollClip = onRollClip,
                    waveforms = waveforms,
                    onNeedWaveform = onNeedWaveform,
                    thumbnails = thumbnails,
                    onNeedThumbnail = onNeedThumbnail,
                )
                HorizontalDivider(thickness = 0.5.dp, color = MaterialTheme.colorScheme.outlineVariant)
            }
            AddTrackRow(onAddTrack = onAddTrack)
            // Empty space below the last track stays scrollable: without this
            // filler the only horizontal-scroll surface is a track row, so a
            // short track list leaves most of the panel as a dead zone.
            val tracksContentHeightDp = TRACK_HEIGHT * tracks.size + ADD_TRACK_ROW_HEIGHT +
                (tracks.size * 0.5f).dp
            val fillerHeightDp = if (tracksViewportHeightPx > 0) {
                (tracksViewportHeightPx / density.density - tracksContentHeightDp.value)
                    .coerceAtLeast(0f).dp
            } else {
                0.dp
            }
            if (fillerHeightDp > 0.dp) {
                Box(
                    Modifier.fillMaxWidth().height(fillerHeightDp)
                        .horizontalScroll(horizontalScrollState)
                        .pointerInput(dpPerMs) {
                            detectTapGestures { onClipSelected(null, ClipSelectionMode.Replace) }
                        }
                ) {
                    Box(Modifier.width(totalContentWidthDp).height(fillerHeightDp))
                }
            }
        }
    }
}

@Composable
private fun TimelineRuler(
    timelineDurationMs: Long,
    dpPerMs: Float,
    maxTimelineWidthDp: Float,
    playheadMs: Long,
    scrollState: ScrollState,
    beatMarkersMs: List<Long>,
    markers: List<RustMarkerSnapshot>,
    exportRange: RustExportRangeSnapshot?,
    contentEndMs: Long,
    onTap: (tapDp: Float) -> Unit,
    onSeek: (Long) -> Unit,
    onMarkerAdd: (Long) -> Unit,
    onMarkerRemove: (String) -> Unit,
    onRangeSetIn: (Long) -> Unit,
    onRangeSetOut: (Long) -> Unit,
    onRangeClear: () -> Unit,
) {
    val textMeasurer = rememberTextMeasurer()
    val rulerTextColor = MaterialTheme.colorScheme.onSurfaceVariant
    val rulerLineColor = MaterialTheme.colorScheme.outlineVariant
    val playheadColor = MaterialTheme.colorScheme.error
    val beatMarkerColor = MaterialTheme.colorScheme.tertiary
    val markerColor = MaterialTheme.colorScheme.secondary
    val rangeColor = MaterialTheme.colorScheme.primary
    val density = LocalDensity.current
    val currentMarkers by rememberUpdatedState(markers)

    var menuTimeMs by remember { mutableStateOf<Long?>(null) }
    var menuMarkerId by remember { mutableStateOf<String?>(null) }
    var menuXDp by remember { mutableStateOf(0f) }

    Row(modifier = Modifier.fillMaxWidth().height(RULER_HEIGHT)) {
        Box(
            Modifier.width(TRACK_HEADER_WIDTH).fillMaxHeight()
                .background(MaterialTheme.colorScheme.surfaceContainerLow),
            contentAlignment = Alignment.CenterEnd,
        ) {
            Text("Time", style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(end = 8.dp))
        }
        VerticalDivider(thickness = 0.5.dp)
        Box(Modifier.weight(1f).fillMaxHeight()) {
            Box(
                Modifier.fillMaxSize().clipToBounds()
                    .horizontalScroll(scrollState)
            ) {
                Canvas(
                    Modifier.width(cappedTimelineWidthDp(timelineDurationMs, dpPerMs, maxTimelineWidthDp).dp)
                        .fillMaxHeight()
                        .pointerInput(dpPerMs) {
                            awaitEachGesture {
                                val down = awaitFirstDown(requireUnconsumed = false)
                                if (currentEvent.buttons.isSecondaryPressed) return@awaitEachGesture
                                val downDp = down.position.x / density.density
                                val hit = markerAt(downDp, currentMarkers, dpPerMs, timelineDurationMs, maxTimelineWidthDp)
                                if (hit != null) {
                                    onSeek(hit.time.usToMs)
                                    return@awaitEachGesture
                                }
                                onTap(downDp)
                                drag(down.id) { change ->
                                    onTap(change.position.x / density.density)
                                    change.consume()
                                }
                            }
                        }
                        .pointerInput(dpPerMs) {
                            awaitPointerEventScope {
                                while (true) {
                                    val event = awaitPointerEvent()
                                    if (event.type == PointerEventType.Press &&
                                        event.buttons.isSecondaryPressed
                                    ) {
                                        val change = event.changes.first()
                                        val contentDp = change.position.x / density.density
                                        menuXDp = (change.position.x - scrollState.value) / density.density
                                        menuTimeMs = xToMs(contentDp, dpPerMs, timelineDurationMs, maxTimelineWidthDp)
                                        menuMarkerId = markerAt(
                                            contentDp,
                                            currentMarkers,
                                            dpPerMs,
                                            timelineDurationMs,
                                            maxTimelineWidthDp,
                                        )?.id
                                        change.consume()
                                    }
                                }
                            }
                        }
                ) {
                    val h = size.height
                    val majorMs = when {
                        dpPerMs >= 0.5f -> 1_000L; dpPerMs >= 0.2f -> 2_000L
                        dpPerMs >= 0.1f -> 5_000L; dpPerMs >= 0.05f -> 10_000L
                        else -> 30_000L
                    }
                    val minorMs = majorMs / 5
                    val visibleMs = visibleDurationMs(timelineDurationMs, dpPerMs, maxTimelineWidthDp)
                    val rangeSpan = exportRange?.let { range ->
                        val startMs = (range.startUs?.usToMs ?: 0L).coerceAtLeast(0L)
                        val endMs = (range.endUs?.usToMs ?: contentEndMs).coerceAtLeast(startMs)
                        msToX(startMs, dpPerMs, timelineDurationMs, maxTimelineWidthDp) to
                            msToX(endMs, dpPerMs, timelineDurationMs, maxTimelineWidthDp)
                    }
                    if (rangeSpan != null) {
                        val startX = rangeSpan.first * density.density
                        val endX = rangeSpan.second * density.density
                        if (endX > startX) {
                            drawRect(
                                rangeColor.copy(alpha = 0.16f),
                                Offset(startX, 0f),
                                Size(endX - startX, h),
                            )
                        }
                    }
                    var ms = 0L
                    while (ms <= visibleMs) {
                        val x = ms * dpPerMs * density.density
                        if (ms % majorMs == 0L) {
                            drawLine(rulerLineColor, Offset(x, h * 0.4f), Offset(x, h), 1.5f)
                            val result = textMeasurer.measure(
                                formatRulerTime(ms),
                                TextStyle(fontSize = 10.sp, color = rulerTextColor)
                            )
                            drawText(result, topLeft = Offset(x + 3f, 2f))
                        } else {
                            drawLine(rulerLineColor.copy(0.4f), Offset(x, h * 0.7f), Offset(x, h), 0.5f)
                        }
                        ms += minorMs
                    }
                    val beatTop = h * 0.55f
                    val beatBottom = h * 0.8f
                    for (beatMs in beatMarkersMs) {
                        val bx = msToX(beatMs, dpPerMs, timelineDurationMs, maxTimelineWidthDp) * density.density
                        if (bx < 0f || bx > size.width) continue
                        drawLine(beatMarkerColor, Offset(bx, beatTop), Offset(bx, beatBottom), 1f)
                    }
                    for (marker in markers) {
                        val mx = msToX(marker.time.usToMs, dpPerMs, timelineDurationMs, maxTimelineWidthDp) * density.density
                        if (mx < 0f || mx > size.width) continue
                        drawLine(markerColor, Offset(mx, h * 0.3f), Offset(mx, h), 1.5f)
                        val flag = androidx.compose.ui.graphics.Path().apply {
                            moveTo(mx - 4f, 0f)
                            lineTo(mx + 4f, 0f)
                            lineTo(mx + 4f, h * 0.24f)
                            lineTo(mx, h * 0.3f)
                            lineTo(mx - 4f, h * 0.24f)
                            close()
                        }
                        drawPath(flag, markerColor)
                    }
                    val phX = msToX(playheadMs, dpPerMs, timelineDurationMs, maxTimelineWidthDp) * density.density
                    if (rangeSpan != null) {
                        val startX = rangeSpan.first * density.density
                        val endX = rangeSpan.second * density.density
                        drawLine(rangeColor, Offset(startX, 0f), Offset(startX, h), 2.5f)
                        drawLine(rangeColor, Offset(endX, 0f), Offset(endX, h), 2.5f)
                        drawLine(rangeColor, Offset(startX, 0f), Offset(startX + 7f, 0f), 2.5f)
                        drawLine(rangeColor, Offset(endX, 0f), Offset(endX - 7f, 0f), 2.5f)
                        val inLabel = textMeasurer.measure(
                            "I",
                            TextStyle(fontSize = 9.sp, color = rangeColor),
                        )
                        drawText(inLabel, topLeft = Offset(startX + 3f, 2f))
                        val outLabel = textMeasurer.measure(
                            "O",
                            TextStyle(fontSize = 9.sp, color = rangeColor),
                        )
                        drawText(outLabel, topLeft = Offset(endX - outLabel.size.width - 3f, 2f))
                    }
                    val hs = PLAYHEAD_HEAD_SIZE.toPx()
                    val path = androidx.compose.ui.graphics.Path().apply {
                        moveTo(phX - hs / 2, 0f); lineTo(phX + hs / 2, 0f); lineTo(phX, hs); close()
                    }
                    drawPath(path, playheadColor)
                    drawLine(playheadColor, Offset(phX, hs), Offset(phX, h), 2f)
                }
            }

            val menuMs = menuTimeMs
            DropdownMenu(
                expanded = menuMs != null,
                onDismissRequest = { menuTimeMs = null; menuMarkerId = null },
                offset = DpOffset(menuXDp.dp, RULER_HEIGHT),
            ) {
                DropdownMenuItem(
                    text = { Text("Add marker at ${formatRulerTime(menuMs ?: 0L)}") },
                    leadingIcon = { Icon(Icons.Default.BookmarkAdd, null, Modifier.size(18.dp)) },
                    onClick = {
                        menuMs?.let { onMarkerAdd(it) }
                        menuTimeMs = null
                        menuMarkerId = null
                    },
                )
                val markerId = menuMarkerId
                if (markerId != null) {
                    DropdownMenuItem(
                        text = { Text("Remove marker") },
                        leadingIcon = {
                            Icon(
                                Icons.Default.Delete, null,
                                Modifier.size(18.dp),
                                tint = MaterialTheme.colorScheme.error,
                            )
                        },
                        onClick = {
                            onMarkerRemove(markerId)
                            menuTimeMs = null
                            menuMarkerId = null
                        },
                    )
                }
                val rangeTimeMs = menuMs
                DropdownMenuItem(
                    text = { Text("Set in point") },
                    leadingIcon = { Icon(Icons.Default.FirstPage, null, Modifier.size(18.dp)) },
                    onClick = {
                        rangeTimeMs?.let(onRangeSetIn)
                        menuTimeMs = null
                        menuMarkerId = null
                    },
                )
                DropdownMenuItem(
                    text = { Text("Set out point") },
                    leadingIcon = { Icon(Icons.Default.LastPage, null, Modifier.size(18.dp)) },
                    onClick = {
                        rangeTimeMs?.let(onRangeSetOut)
                        menuTimeMs = null
                        menuMarkerId = null
                    },
                )
                if (exportRange != null) {
                    DropdownMenuItem(
                        text = { Text("Clear in/out") },
                        leadingIcon = { Icon(Icons.Default.Close, null, Modifier.size(18.dp)) },
                        onClick = {
                            onRangeClear()
                            menuTimeMs = null
                            menuMarkerId = null
                        },
                    )
                }
            }
        }
    }
}

private fun markerAt(
    xDp: Float,
    markers: List<RustMarkerSnapshot>,
    dpPerMs: Float,
    timelineDurationMs: Long,
    maxTimelineWidthDp: Float,
): RustMarkerSnapshot? {
    var best: RustMarkerSnapshot? = null
    var bestDist = MARKER_HIT_TOLERANCE_DP
    for (marker in markers) {
        val x = msToX(marker.time.usToMs, dpPerMs, timelineDurationMs, maxTimelineWidthDp)
        val dist = kotlin.math.abs(x - xDp)
        if (dist <= bestDist) {
            best = marker
            bestDist = dist
        }
    }
    return best
}

@Composable
private fun TrackRow(
    track: RustTrackSnapshot,
    allTracks: List<RustTrackSnapshot>,
    dpPerMs: Float,
    totalContentWidthDp: Dp,
    timelineDurationMs: Long,
    maxTimelineWidthDp: Float,
    playheadMs: Long,
    selectedClipIds: Set<String>,
    snapIndicatorMs: Long?,
    scrollState: ScrollState,
    canRemove: Boolean,
    canMoveUp: Boolean,
    canMoveDown: Boolean,
    soloActive: Boolean,
    playheadColor: Color,
    snapLineColor: Color,
    onClipSelected: (String?, ClipSelectionMode) -> Unit,
    onBeginEdit: () -> Unit,
    onClipMoveAbsolute: (String, Long) -> Unit,
    onClipMoveToTrack: (String, String, String) -> Unit,
    onSelectionMoveToTrack: (String, String) -> Unit,
    onCommitEdit: () -> Unit,
    onCancelEdit: () -> Unit,
    onClipTrimStartAbsolute: (String, Long) -> Unit,
    onClipTrimEndAbsolute: (String, Long) -> Unit,
    onToggleMute: () -> Unit,
    onToggleSolo: () -> Unit,
    onToggleLock: () -> Unit,
    onMoveUp: () -> Unit,
    onMoveDown: () -> Unit,
    onRemoveTrack: () -> Unit,
    onSnapPosition: (Long, Set<String>) -> Long,
    onClearSnap: () -> Unit,
    onPlayheadChange: (Long) -> Unit,
    onSplitClip: (String) -> Unit,
    onJoinClip: (String) -> Unit,
    onDuplicateClip: (String) -> Unit,
    onCopyClip: (String) -> Unit,
    onCutClip: (String) -> Unit,
    onPaste: () -> Unit,
    canPaste: Boolean,
    onDeleteClip: (String) -> Unit,
    onRippleDeleteClip: (String) -> Unit = {},
    onToggleClipMute: (String) -> Unit = {},
    onSplitAll: () -> Unit = {},
    onCloseGap: (String) -> Unit = {},
    onSlipClip: (String, Boolean) -> Unit = { _, _ -> },
    onSlideClip: (String, Boolean) -> Unit = { _, _ -> },
    onRollClip: (String, Boolean) -> Unit = { _, _ -> },
    waveforms: Map<String, List<Float>> = emptyMap(),
    onNeedWaveform: (String) -> Unit = {},
    thumbnails: Map<ThumbnailKey, ImageData?> = emptyMap(),
    onNeedThumbnail: (ThumbnailKey) -> Unit = {},
) {
    val density = LocalDensity.current

    val visibleStartMs = remember(scrollState, dpPerMs, timelineDurationMs, density) {
        derivedStateOf { xToMs(scrollState.value / density.density, dpPerMs, timelineDurationMs, maxTimelineWidthDp) }
    }
    val visibleEndMs = remember(scrollState, dpPerMs, timelineDurationMs, density) {
        derivedStateOf {
            xToMs(
                (scrollState.value + scrollState.viewportSize) / density.density,
                dpPerMs,
                timelineDurationMs,
                maxTimelineWidthDp,
            )
        }
    }

    Row(modifier = Modifier.fillMaxWidth().height(TRACK_HEIGHT)) {
        TrackHeader(
            track = track,
            canRemove = canRemove,
            canMoveUp = canMoveUp,
            canMoveDown = canMoveDown,
            soloActive = soloActive,
            onToggleMute = onToggleMute,
            onToggleSolo = onToggleSolo,
            onToggleLock = onToggleLock,
            onMoveUp = onMoveUp,
            onMoveDown = onMoveDown,
            onRemoveTrack = onRemoveTrack,
            modifier = Modifier.width(TRACK_HEADER_WIDTH).fillMaxHeight(),
        )
        VerticalDivider(thickness = 0.5.dp)

        Box(
            Modifier.weight(1f).fillMaxHeight().clipToBounds()
                .horizontalScroll(scrollState)
                .pointerInput(dpPerMs) {
                    detectTapGestures { onClipSelected(null, ClipSelectionMode.Replace) }
                }
        ) {
            Box(Modifier.width(totalContentWidthDp).fillMaxHeight()) {
                val sameTypeUnlocked = allTracks
                    .filter { it.kind == track.kind && !it.locked }
                    .map { it.id }
                val sameTypeIndex = sameTypeUnlocked.indexOf(track.id)

                track.clips.forEachIndexed { clipIndex, clip ->
                    val leftDp = msToX(clipStartMs(clip), dpPerMs, timelineDurationMs, maxTimelineWidthDp)
                    val rightDp = msToX(clipEndMs(clip), dpPerMs, timelineDurationMs, maxTimelineWidthDp)
                    val widthDp = (rightDp - leftDp).coerceAtLeast(1f).dp
                    val isSelected = clip.id in selectedClipIds
                    val inMultiSelection = isSelected && selectedClipIds.size > 1

                    ClipBlock(
                        clip = clip,
                        trackKind = track.kind,
                        widthDp = widthDp,
                        isSelected = isSelected,
                        isLocked = track.locked,
                        isMuted = track.muted,
                        dpPerMs = dpPerMs,
                        playheadMs = playheadMs,
                        modifier = Modifier.offset(x = leftDp.dp).fillMaxHeight().padding(vertical = 2.dp),
                        onTap = { mode -> onClipSelected(clip.id, mode) },
                        onBeginEdit = onBeginEdit,
                        onDragAbsolute = { absoluteMs ->
                            val snapExcludeIds = if (inMultiSelection) selectedClipIds else setOf(clip.id)
                            val snapped = onSnapPosition(absoluteMs, snapExcludeIds)
                            onClipMoveAbsolute(clip.id, snapped)
                        },
                        onDragEnd = { onCommitEdit(); onClearSnap() },
                        onDragCancel = { onCancelEdit(); onClearSnap() },
                        onTrimStartAbsolute = { newStartMs ->
                            onClipTrimStartAbsolute(clip.id, newStartMs)
                        },
                        onTrimEndAbsolute = { newEndMs ->
                            onClipTrimEndAbsolute(clip.id, newEndMs)
                        },
                        onTrimEnd = { onCommitEdit() },
                        onTrimCancel = { onCancelEdit() },
                        onSetPlayhead = { onPlayheadChange(clipStartMs(clip)) },
                        onSplit = { onSplitClip(clip.id) },
                        onJoin = { onJoinClip(clip.id) },
                        canJoin = canJoinWithNext(clip, track.clips.getOrNull(clipIndex + 1)),
                        onDuplicate = { onDuplicateClip(clip.id) },
                        onCopy = { onCopyClip(clip.id) },
                        onCut = { onCutClip(clip.id) },
                        onPaste = onPaste,
                        canPaste = canPaste,
                        onDelete = { onDeleteClip(clip.id) },
                        onRippleDelete = { onRippleDeleteClip(clip.id) },
                        onToggleMute = { onToggleClipMute(clip.id) },
                        onSplitAll = onSplitAll,
                        onCloseGap = { onCloseGap(track.id) },
                        canSlip = canSlipClip(clip),
                        canSlide = canSlideClip(
                            track.clips.getOrNull(clipIndex - 1),
                            clip,
                            track.clips.getOrNull(clipIndex + 1),
                        ),
                        canRoll = canRollClip(clip, track.clips.getOrNull(clipIndex + 1)),
                        onSlipClip = onSlipClip,
                        onSlideClip = onSlideClip,
                        onRollClip = onRollClip,
                        waveform = waveforms[
                            (clip.kind as? RustAudioClipKind)?.sourcePath
                                ?: (clip.kind as? RustVideoClipKind)?.sourcePath
                        ].orEmpty(),
                        onNeedWaveform = onNeedWaveform,
                        thumbnails = thumbnails,
                        onNeedThumbnail = onNeedThumbnail,
                        visibleStartMs = visibleStartMs,
                        visibleEndMs = visibleEndMs,
                        trackId = track.id,
                        sameTypeIndex = sameTypeIndex,
                        sameTypeTrackIds = sameTypeUnlocked,
                        onMoveToTrack = { toTrackId ->
                            if (inMultiSelection) {
                                onSelectionMoveToTrack(clip.id, toTrackId)
                            } else {
                                onClipMoveToTrack(clip.id, track.id, toTrackId)
                            }
                        },
                    )
                }

                Box(
                    Modifier.offset(x = msToX(playheadMs, dpPerMs, timelineDurationMs, maxTimelineWidthDp).dp - 0.5.dp)
                        .width(1.5.dp).fillMaxHeight().background(playheadColor)
                )

                if (snapIndicatorMs != null) {
                    val snapDp = msToX(snapIndicatorMs, dpPerMs, timelineDurationMs, maxTimelineWidthDp).dp
                    Canvas(
                        Modifier.offset(x = snapDp - 0.5.dp).width(1.dp).fillMaxHeight()
                    ) {
                        drawLine(
                            snapLineColor, Offset(0f, 0f), Offset(0f, size.height),
                            strokeWidth = 1.5f,
                            pathEffect = PathEffect.dashPathEffect(floatArrayOf(6f, 4f)),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun ClipBlock(
    clip: RustClipSnapshot,
    trackKind: RustTrackKind,
    widthDp: Dp,
    isSelected: Boolean,
    isLocked: Boolean,
    isMuted: Boolean,
    dpPerMs: Float,
    playheadMs: Long,
    modifier: Modifier = Modifier,
    onTap: (ClipSelectionMode) -> Unit,
    onBeginEdit: () -> Unit,
    onDragAbsolute: (absoluteStartMs: Long) -> Unit,
    onDragEnd: () -> Unit,
    onDragCancel: () -> Unit,
    onTrimStartAbsolute: (newStartMs: Long) -> Unit,
    onTrimEndAbsolute: (newEndMs: Long) -> Unit,
    onTrimEnd: () -> Unit,
    onTrimCancel: () -> Unit,
    onSetPlayhead: () -> Unit,
    onSplit: () -> Unit,
    onJoin: () -> Unit = {},
    canJoin: Boolean = false,
    onDuplicate: () -> Unit,
    onCopy: () -> Unit = {},
    onCut: () -> Unit = {},
    onPaste: () -> Unit = {},
    canPaste: Boolean = false,
    onDelete: () -> Unit,
    onRippleDelete: () -> Unit = {},
    onToggleMute: () -> Unit = {},
    onSplitAll: () -> Unit = {},
    onCloseGap: () -> Unit = {},
    canSlip: Boolean = false,
    canSlide: Boolean = false,
    canRoll: Boolean = false,
    onSlipClip: (String, Boolean) -> Unit = { _, _ -> },
    onSlideClip: (String, Boolean) -> Unit = { _, _ -> },
    onRollClip: (String, Boolean) -> Unit = { _, _ -> },
    waveform: List<Float> = emptyList(),
    onNeedWaveform: (String) -> Unit = {},
    thumbnails: Map<ThumbnailKey, ImageData?> = emptyMap(),
    onNeedThumbnail: (ThumbnailKey) -> Unit = {},
    visibleStartMs: State<Long>,
    visibleEndMs: State<Long>,
    trackId: String,
    sameTypeIndex: Int,
    sameTypeTrackIds: List<String>,
    onMoveToTrack: (toTrackId: String) -> Unit,
) {
    val density = LocalDensity.current

    val currentStartMs by rememberUpdatedState(clipStartMs(clip))
    val currentDurationMs by rememberUpdatedState(clipDurationMs(clip))
    val currentTrackId by rememberUpdatedState(trackId)
    val currentSameTypeIndex by rememberUpdatedState(sameTypeIndex)
    val currentSameTypeTrackIds by rememberUpdatedState(sameTypeTrackIds)
    val currentOnMoveToTrack by rememberUpdatedState(onMoveToTrack)

    val bgColor = when (trackKind) {
        RustTrackKind.Video -> MaterialTheme.colorScheme.primaryContainer
        RustTrackKind.Audio -> MaterialTheme.colorScheme.secondaryContainer
        RustTrackKind.Text -> MaterialTheme.colorScheme.tertiaryContainer
        RustTrackKind.Subtitle -> MaterialTheme.colorScheme.primaryContainer.copy(alpha = 0.7f)
    }.let { if (isMuted) it.copy(alpha = 0.5f) else it }

    val borderColor = if (isSelected) MaterialTheme.colorScheme.primary else Color.Transparent
    val trimHandleColor = if (isSelected) MaterialTheme.colorScheme.primary
    else MaterialTheme.colorScheme.onSurface.copy(alpha = 0.3f)

    val onContainerColor = when (trackKind) {
        RustTrackKind.Video -> MaterialTheme.colorScheme.onPrimaryContainer
        RustTrackKind.Audio -> MaterialTheme.colorScheme.onSecondaryContainer
        RustTrackKind.Text -> MaterialTheme.colorScheme.onTertiaryContainer
        RustTrackKind.Subtitle -> MaterialTheme.colorScheme.onPrimaryContainer.copy(alpha = 0.7f)
    }

    val clipLabel = when (val kind = clip.kind) {
        is RustVideoClipKind -> kind.sourcePath.substringAfterLast("/").substringAfterLast("\\")
        is RustAudioClipKind -> kind.sourcePath.substringAfterLast("/").substringAfterLast("\\")
        is RustTextClipKind -> "T: ${kind.text}"
        is RustSubtitleClipKind -> kind.sourcePath.substringAfterLast("/").substringAfterLast("\\")
        is RustAdjustmentClipKind -> "Adjustment"
    }

    val canSplit = isTrimmableClip(clip) &&
            playheadMs > clipStartMs(clip) &&
            playheadMs < clipEndMs(clip)

    var showContextMenu by remember { mutableStateOf(false) }
    val tapSelectionMode = remember { mutableStateOf(ClipSelectionMode.Replace) }

    val waveformSourcePath = (clip.kind as? RustAudioClipKind)?.sourcePath
    LaunchedEffect(waveformSourcePath) {
        if (waveformSourcePath != null && trackKind == RustTrackKind.Audio) {
            onNeedWaveform(waveformSourcePath)
        }
    }

    val videoSourcePath = (clip.kind as? RustVideoClipKind)?.sourcePath
    val filmstripCount = if (videoSourcePath != null && trackKind == RustTrackKind.Video) {
        filmstripFrameCount(widthDp)
    } else {
        0
    }
    val filmstripKeys = remember(
        videoSourcePath, clip.sourceStartUs, clip.sourceEndUs,
        clip.sourceTotalDurationUs, filmstripCount,
    ) {
        if (videoSourcePath == null || filmstripCount <= 0) {
            emptyList()
        } else {
            val range = clipSourceRange(clip)
            filmstripTimestamps(range.first, range.last, filmstripCount)
                .map { thumbnailKey(videoSourcePath, it) }
        }
    }
    val filmstripPresent = filmstripKeys.map { thumbnails.containsKey(it) }
    LaunchedEffect(filmstripKeys, filmstripPresent, visibleStartMs, visibleEndMs) {
        if (filmstripKeys.isEmpty()) return@LaunchedEffect
        snapshotFlow {
            val visibleStart = visibleStartMs.value
            val visibleEnd = visibleEndMs.value
            val clipStart = currentStartMs
            val clipEnd = currentStartMs + currentDurationMs
            clipEnd > visibleStart && clipStart < visibleEnd
        }
            .distinctUntilChanged()
            .collect { visible ->
                if (!visible) return@collect
                for (index in filmstripKeys.indices) {
                    if (!filmstripPresent[index]) onNeedThumbnail(filmstripKeys[index])
                }
            }
    }
    val filmstripFrames = remember(
        thumbnails, videoSourcePath, clip.sourceStartUs,
        clip.sourceEndUs, clip.sourceTotalDurationUs, filmstripCount,
    ) {
        if (videoSourcePath == null || filmstripCount <= 0) {
            emptyList()
        } else {
            val range = clipSourceRange(clip)
            val firstBucketUs = range.first / THUMBNAIL_BUCKET_US * THUMBNAIL_BUCKET_US
            val cached = thumbnails.entries
                .filter { (key, image) ->
                    image != null && key.sourcePath == videoSourcePath &&
                        key.timestampBucketUs in firstBucketUs..range.last
                }
                .sortedBy { it.key.timestampBucketUs }
                .mapNotNull { it.value }
            sampleFilmstripFrames(cached, filmstripCount).let { sampled ->
                if (sampled.size == filmstripCount) {
                    sampled
                } else {
                    MutableList<ImageData?>(filmstripCount) { null }.also { slots ->
                        for (index in sampled.indices) {
                            slots[index * filmstripCount / sampled.size] = sampled[index]
                        }
                    }
                }
            }
        }
    }
    val filmstripBitmaps = remember(filmstripFrames) {
        filmstripFrames.map { it?.toImageBitmap() }
    }

    Box(modifier = modifier.width(widthDp)) {
        Surface(
            modifier = Modifier
                .fillMaxSize()
                .padding(horizontal = if (!isLocked && isTrimmableClip(clip)) TRIM_HANDLE_WIDTH else 0.dp)
                .clip(RoundedCornerShape(6.dp))
                .border(if (isSelected) 2.dp else 0.dp, borderColor, RoundedCornerShape(6.dp))
                .pointerInput(clip.id) {
                    awaitPointerEventScope {
                        while (true) {
                            val modifiers = awaitPointerEvent(PointerEventPass.Initial).keyboardModifiers
                            tapSelectionMode.value = when {
                                modifiers.isShiftPressed -> ClipSelectionMode.Extend
                                modifiers.isCtrlPressed || modifiers.isMetaPressed -> ClipSelectionMode.Toggle
                                else -> ClipSelectionMode.Replace
                            }
                        }
                    }
                }
                .pointerInput(clip.id) {
                    detectTapGestures(
                        onTap = { onTap(tapSelectionMode.value) },
                        onLongPress = { showContextMenu = true },
                    )
                }
                .pointerInput(clip.id, dpPerMs, isLocked) {
                    if (isLocked) return@pointerInput
                    var dragStartMs = 0L
                    var totalDragPxX = 0f
                    var totalDragPxY = 0f

                    val trackHeightPx = with(density) { TRACK_HEIGHT.toPx() }

                    detectDragGestures(
                        onDragStart = {
                            dragStartMs = currentStartMs
                            totalDragPxX = 0f
                            totalDragPxY = 0f
                            onBeginEdit()
                        },
                        onDrag = { change, dragAmount ->
                            change.consume()
                            totalDragPxX += dragAmount.x
                            totalDragPxY += dragAmount.y

                            if (abs(totalDragPxX) < 2f) return@detectDragGestures
                            val totalDeltaMs = (totalDragPxX / density.density / dpPerMs).toLong()
                            onDragAbsolute((dragStartMs + totalDeltaMs).coerceAtLeast(0))
                        },
                        onDragEnd = {
                            if (currentSameTypeTrackIds.isEmpty()) {
                                onDragEnd()
                                return@detectDragGestures
                            }
                            val shift = if (abs(totalDragPxY) < trackHeightPx * 0.5f) 0
                                else round(totalDragPxY / trackHeightPx).toInt()
                            val targetIndex = (currentSameTypeIndex + shift).coerceIn(0, currentSameTypeTrackIds.lastIndex)
                            val targetTrackId = currentSameTypeTrackIds.getOrNull(targetIndex)

                            if (targetTrackId != null && targetTrackId != currentTrackId) {
                                currentOnMoveToTrack(targetTrackId)
                            }

                            onDragEnd()
                        },
                        onDragCancel = onDragCancel,
                    )
                },
            color = bgColor,
            shape = RoundedCornerShape(6.dp),
            tonalElevation = if (isSelected) 4.dp else 1.dp,
        ) {
            Box(Modifier.fillMaxSize()) {
                if (filmstripBitmaps.any { it != null }) {
                    Canvas(Modifier.fillMaxSize()) {
                        if (size.width <= 0f || size.height <= 0f) return@Canvas
                        val slotWidth = size.width / filmstripBitmaps.size
                        filmstripBitmaps.forEachIndexed { index, bitmap ->
                            if (bitmap == null) return@forEachIndexed
                            val scale = size.height / bitmap.height.coerceAtLeast(1)
                            val drawWidth = bitmap.width * scale
                            val left = index * slotWidth
                            clipRect(left, 0f, left + slotWidth, size.height) {
                                drawImage(
                                    image = bitmap,
                                    dstOffset = IntOffset(
                                        (left + (slotWidth - drawWidth) / 2f).roundToInt(),
                                        0,
                                    ),
                                    dstSize = IntSize(drawWidth.roundToInt(), size.height.roundToInt()),
                                    alpha = if (isMuted) 0.5f else 1f,
                                )
                            }
                        }
                        drawRect(
                            brush = Brush.horizontalGradient(
                                0f to bgColor.copy(alpha = 0.8f),
                                0.45f to bgColor.copy(alpha = 0f),
                            ),
                        )
                    }
                }
                val visibleWaveform = remember(waveform, clip.sourceStartUs, clip.sourceEndUs, clip.sourceTotalDurationUs) {
                    sliceWaveformForClip(waveform, clip.sourceStartUs, clip.sourceEndUs, clip.sourceTotalDurationUs)
                }
                if (visibleWaveform.isNotEmpty() && trackKind == RustTrackKind.Audio) {
                    val barColor = onContainerColor.copy(alpha = 0.45f)
                    Canvas(
                        modifier = Modifier.fillMaxSize()
                            .padding(horizontal = 6.dp, vertical = 5.dp),
                    ) {
                        val n = visibleWaveform.size
                        val w = size.width
                        val h = size.height
                        val stepX = w / n.coerceAtLeast(1)
                        for (i in visibleWaveform.indices) {
                            val peak = visibleWaveform[i].coerceIn(0f, 1f)
                            val barH = (peak * h * 0.9f).coerceAtLeast(1f)
                            val cx = i * stepX + stepX / 2f
                            drawLine(
                                barColor,
                                Offset(cx, (h - barH) / 2f),
                                Offset(cx, (h + barH) / 2f),
                                strokeWidth = (stepX * 0.6f).coerceAtLeast(1f),
                            )
                        }
                    }
                }
                Row(
                    Modifier.fillMaxSize().padding(horizontal = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                if (clip.kind is RustVideoClipKind && clip.speed != 1.0) {
                    Text("${clip.speed}x", style = MaterialTheme.typography.labelSmall,
                        color = onContainerColor.copy(alpha = 0.7f), fontSize = 8.sp)
                    Spacer(Modifier.width(2.dp))
                }
                Text(clipLabel, style = MaterialTheme.typography.labelSmall, maxLines = 1,
                    overflow = TextOverflow.Ellipsis, color = onContainerColor,
                    modifier = Modifier.weight(1f))
                val videoFilters = clip.videoFilters
                if (videoFilters.isNotEmpty()) {
                    Surface(shape = CircleShape, color = MaterialTheme.colorScheme.tertiary,
                        modifier = Modifier.size(14.dp)) {
                        Box(contentAlignment = Alignment.Center) {
                            Text("${videoFilters.size}", fontSize = 8.sp,
                                color = MaterialTheme.colorScheme.onTertiary)
                        }
                    }
                }
                if (isMuted) {
                    Icon(Icons.AutoMirrored.Filled.VolumeOff, null,
                        Modifier.size(10.dp), tint = onContainerColor.copy(0.5f))
                }
                }
            }
        }

        if (!isLocked && isTrimmableClip(clip)) {
            Box(
                Modifier.align(Alignment.CenterStart).width(TRIM_HANDLE_WIDTH).fillMaxHeight()
                    .padding(vertical = 4.dp)
                    .clip(RoundedCornerShape(topStart = 6.dp, bottomStart = 6.dp))
                    .background(trimHandleColor)
                    .pointerInput(clip.id, dpPerMs) {
                        var trimStartMs = 0L
                        var totalTrimPx = 0f
                        detectDragGestures(
                            onDragStart = {
                                trimStartMs = currentStartMs
                                totalTrimPx = 0f
                                onBeginEdit()
                            },
                            onDrag = { change, dragAmount ->
                                change.consume()
                                totalTrimPx += dragAmount.x
                                val deltaMsFromStart = (totalTrimPx / density.density / dpPerMs).toLong()
                                onTrimStartAbsolute(trimStartMs + deltaMsFromStart)
                            },
                            onDragEnd = onTrimEnd,
                            onDragCancel = onTrimCancel,
                        )
                    },
            )
        }

        if (!isLocked && isTrimmableClip(clip)) {
            Box(
                Modifier.align(Alignment.CenterEnd).width(TRIM_HANDLE_WIDTH).fillMaxHeight()
                    .padding(vertical = 4.dp)
                    .clip(RoundedCornerShape(topEnd = 6.dp, bottomEnd = 6.dp))
                    .background(trimHandleColor)
                    .pointerInput(clip.id, dpPerMs) {
                        var trimEndMs = 0L
                        var totalTrimPx = 0f
                        detectDragGestures(
                            onDragStart = {
                                trimEndMs = currentStartMs + currentDurationMs
                                totalTrimPx = 0f
                                onBeginEdit()
                            },
                            onDrag = { change, dragAmount ->
                                change.consume()
                                totalTrimPx += dragAmount.x
                                val deltaMsFromStart = (totalTrimPx / density.density / dpPerMs).toLong()
                                onTrimEndAbsolute(trimEndMs + deltaMsFromStart)
                            },
                            onDragEnd = onTrimEnd,
                            onDragCancel = onTrimCancel,
                        )
                    },
            )
        }

        ClipContextMenu(
            expanded = showContextMenu,
            clip = clip,
            canSplit = canSplit,
            canJoin = canJoin,
            isLocked = isLocked,
            onDismiss = { showContextMenu = false },
            onSplit = onSplit,
            onJoin = onJoin,
            onDuplicate = onDuplicate,
            onCopy = onCopy,
            onCut = onCut,
            onPaste = onPaste,
            canPaste = canPaste,
            onDelete = onDelete,
            onSetAsPlayhead = onSetPlayhead,
            onRippleDelete = onRippleDelete,
            onToggleMute = onToggleMute,
            onSplitAll = onSplitAll,
            onCloseGap = onCloseGap,
            canSlip = canSlip,
            canSlide = canSlide,
            canRoll = canRoll,
            onSlipLeft = { onSlipClip(clip.id, true) },
            onSlipRight = { onSlipClip(clip.id, false) },
            onSlideLeft = { onSlideClip(clip.id, true) },
            onSlideRight = { onSlideClip(clip.id, false) },
            onRollLeft = { onRollClip(clip.id, true) },
            onRollRight = { onRollClip(clip.id, false) },
        )

        val kfs = clip.keyframes.keyframes
        if (kfs.isNotEmpty() && clip.timelineDurationUs > 0L) {
            val groupedByOffset = remember(kfs, clip.timelineDurationUs) {
                kfs.groupBy { it.offset.coerceIn(0L, clip.timelineDurationUs) }
                    .mapValues { (_, v) -> v.sortedBy { it.param } }
            }
            val clipDurationUs = clip.timelineDurationUs
            Canvas(modifier = Modifier.fillMaxSize()) {
                val w = size.width
                val h = size.height
                val diamondSize = 5f
                val stackGap = diamondSize * 2f + 1f
                val maxVisible = 4
                for ((offset, keysAtOffset) in groupedByOffset) {
                    val x = (offset.toFloat() / clipDurationUs.toFloat()) * w
                    val cx = x.coerceIn(diamondSize, w - diamondSize)
                    val count = keysAtOffset.size
                    val showCount = minOf(count, maxVisible)
                    for (i in 0 until showCount) {
                        val color = resolveParamColor(keysAtOffset[i].param)
                        val cy = h - diamondSize - (showCount - 1 - i) * stackGap
                        val path = androidx.compose.ui.graphics.Path().apply {
                            moveTo(cx, cy - diamondSize)
                            lineTo(cx + diamondSize, cy)
                            lineTo(cx, cy + diamondSize)
                            lineTo(cx - diamondSize, cy)
                            close()
                        }
                        drawPath(path, color)
                    }
                    if (count > maxVisible) {
                        val dotY = h - diamondSize - showCount * stackGap
                        drawCircle(Color.Gray, 2f, Offset(cx, dotY))
                    }
                }
            }
        }
    }
}

private fun clipStartMs(clip: RustClipSnapshot): Long = clip.timelineStartUs / 1000L

/**
 * Full-file waveform buckets cover [0, totalDurationUs]; the clip only shows
 * [sourceStartUs, sourceEndUs], so slice to the visible range. Falls back to
 * the full waveform when range metadata is missing.
 */
private fun sliceWaveformForClip(
    full: List<Float>,
    sourceStartUs: Long,
    sourceEndUs: Long,
    totalDurationUs: Long,
): List<Float> {
    if (full.isEmpty()) return full
    if (totalDurationUs <= 0L) return full
    if (sourceEndUs <= sourceStartUs) return full
    val n = full.size
    val start = sourceStartUs.coerceIn(0L, totalDurationUs)
    val end = sourceEndUs.coerceIn(start, totalDurationUs)
    if (start == 0L && end == totalDurationUs) return full
    val fromIdx = ((start.toDouble() / totalDurationUs) * n).toInt().coerceIn(0, n - 1)
    val toIdx = ((end.toDouble() / totalDurationUs) * n).toInt().coerceIn(fromIdx + 1, n)
    if (fromIdx == 0 && toIdx == n) return full
    return full.subList(fromIdx, toIdx)
}

private fun filmstripFrameCount(widthDp: Dp): Int =
    ceil(widthDp.value / FILMSTRIP_FRAME_WIDTH.value).toInt().coerceIn(1, MAX_FILMSTRIP_FRAMES)

private fun clipSourceRange(clip: RustClipSnapshot): LongRange {
    val total = clip.sourceTotalDurationUs
    val start = if (total > 0L) clip.sourceStartUs.coerceIn(0L, total)
    else clip.sourceStartUs.coerceAtLeast(0L)
    val end = if (total > 0L) clip.sourceEndUs.coerceIn(start, total)
    else clip.sourceEndUs.coerceAtLeast(start)
    return start..end
}

private fun filmstripTimestamps(sourceStartUs: Long, sourceEndUs: Long, count: Int): List<Long> {
    if (count <= 0) return emptyList()
    val start = sourceStartUs.coerceAtLeast(0L)
    if (sourceEndUs <= start) return listOf(start)
    val span = sourceEndUs - start
    return List(count) { index ->
        start + (span.toDouble() * (index + 0.5) / count).toLong()
    }
}

private fun sampleFilmstripFrames(frames: List<ImageData>, count: Int): List<ImageData> {
    if (count <= 0) return emptyList()
    if (frames.size <= count) return frames
    if (count == 1) return listOf(frames[frames.size / 2])
    return List(count) { index -> frames[index * (frames.size - 1) / (count - 1)] }
}

private fun clipDurationMs(clip: RustClipSnapshot): Long = clip.timelineDurationUs / 1000L

private fun clipEndMs(clip: RustClipSnapshot): Long = (clip.timelineStartUs + clip.timelineDurationUs) / 1000L

/// Mirrors the engine's join preconditions so the menu item is only enabled
/// for two pieces of one cut, not for any two neighbours.
private fun canJoinWithNext(clip: RustClipSnapshot, next: RustClipSnapshot?): Boolean {
    if (next == null) return false
    if (clip.speed != next.speed || !clip.speed.isFinite()) return false
    if (next.timelineStartUs != clip.timelineStartUs + clip.timelineDurationUs) return false
    return if (clip.speed < 0.0) {
        next.sourceEndUs == clip.sourceStartUs
    } else {
        next.sourceStartUs == clip.sourceEndUs
    }
}

private fun snapshotTimelineDurationMs(snapshot: RustProjectSnapshot): Long {
    return snapshot.timeline.tracks
        .flatMap { it.clips }
        .maxOfOrNull { clipEndMs(it) }
        ?: 0L
}

private fun isTrimmableClip(clip: RustClipSnapshot): Boolean =
    clip.kind is RustVideoClipKind || clip.kind is RustAudioClipKind
        || clip.kind is RustTextClipKind || clip.kind is RustSubtitleClipKind
        || clip.kind is RustAdjustmentClipKind

private fun hasSpeedRamp(clip: RustClipSnapshot): Boolean =
    clip.keyframes.keyframes.any { it.param == KeyframeParams.SPEED }

private fun isSourceBacked(clip: RustClipSnapshot): Boolean =
    clip.kind is RustVideoClipKind || clip.kind is RustAudioClipKind

private fun canSlipClip(clip: RustClipSnapshot): Boolean =
    isSourceBacked(clip) && !hasSpeedRamp(clip) &&
        (clip.sourceStartUs > 0L || clip.sourceTotalDurationUs > clip.sourceEndUs)

private fun canSlideClip(
    previous: RustClipSnapshot?,
    clip: RustClipSnapshot,
    next: RustClipSnapshot?,
): Boolean =
    previous != null && next != null &&
        previous.endUs == clip.timelineStartUs &&
        next.timelineStartUs == clip.endUs &&
        !hasSpeedRamp(previous) && !hasSpeedRamp(clip) && !hasSpeedRamp(next)

private fun canRollClip(clip: RustClipSnapshot, next: RustClipSnapshot?): Boolean =
    next != null && next.timelineStartUs == clip.endUs &&
        !hasSpeedRamp(clip) && !hasSpeedRamp(next)

private fun resolveParamColor(param: String): Color {
    if (param.startsWith("filter.")) return Color(0xFFEF5350)
    return paramDefOrUnknown(param).color
}
