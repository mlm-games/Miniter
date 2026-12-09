package org.mlm.miniter.ui.components.preview

import androidx.compose.foundation.Image
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateRotation
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.VideoFile
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.Paint
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.isAltPressed
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.ceil
import kotlin.math.roundToLong
import io.github.kdroidfilter.composemediaplayer.InitialPlayerState
import io.github.kdroidfilter.composemediaplayer.VideoPlayerSurface
import io.github.kdroidfilter.composemediaplayer.rememberVideoPlayerState
import io.github.mlmgames.settings.core.SettingsRepository
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import org.koin.compose.koinInject
import org.mlm.miniter.editor.RustProjectStore
import org.mlm.miniter.preview.CompositePreviewQueue
import org.mlm.miniter.preview.MAX_PREVIEW_PIXELS
import org.mlm.miniter.preview.CompositeRequest
import org.mlm.miniter.preview.ExistingRustCompositeBackend
import org.mlm.miniter.preview.PixelSize
import org.mlm.miniter.preview.choosePreviewSize
import org.mlm.miniter.editor.model.*
import org.mlm.miniter.engine.ImageData
import org.mlm.miniter.rust.RustCoreSession
import org.mlm.miniter.engine.toImageBitmap
import org.mlm.miniter.settings.AppSettings
import org.mlm.miniter.platform.isWasmPlatform
import org.mlm.miniter.platform.normalizeMediaUriForPlayback
import org.mlm.miniter.platform.SupportedFormats
import org.mlm.miniter.project.KeyframeParams
import org.mlm.miniter.project.pixelSize
import org.mlm.miniter.project.defaultOf
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.sin
import kotlin.time.TimeSource

private suspend fun seekToPosition(
    playerState: io.github.kdroidfilter.composemediaplayer.VideoPlayerState,
    sourceTimeMs: Long,
    durationMs: Long,
    maxValue: Float = 1000f,
    postDelayMs: Long = 0
) {
    if (durationMs <= 0L) return
    // The player's own seekTo silently no-ops while its internal duration
    // is still 0 (buffering after open/clip-switch), even when our caller
    // already has a fallback duration. Wait briefly for it to become ready
    // so early seeks land instead of being dropped.
    var readinessWaits = 0
    while (playerState.duration <= 0.0 && readinessWaits < 30) {
        delay(100)
        readinessWaits++
    }
    // Seek to 1ms instead of exactly 0: from STATE_ENDED, ExoPlayer keeps
    // the black end frame for a seek to 0 until play() is called, so a
    // paused scrub back to the start would stay black.
    val clampedSourceMs = sourceTimeMs.coerceIn(0L, durationMs)
        .let {
            when {
                it == 0L && durationMs > 1L -> 1L
                it == durationMs && durationMs > 1L -> durationMs - 1L
                else -> it
            }
        }
    val sliderTarget = (clampedSourceMs.toFloat() / durationMs * maxValue)
        .coerceIn(0f, maxValue)
    if (!sliderTarget.isNaN() && !sliderTarget.isInfinite()) {
        playerState.sliderPos = sliderTarget
        playerState.userDragging = true
        delay(50)
        playerState.userDragging = false
        playerState.seekTo(playerState.sliderPos)
        if (postDelayMs > 0) delay(postDelayMs)
    }
}

private fun isStillImagePath(path: String): Boolean {
    val ext = path.substringAfterLast('.').lowercase()
    return ext in SupportedFormats.imageExtensions.map { it.lowercase() } ||
        ext == "heic" || ext == "heif" || ext == "avif" || ext == "jxl"
}

sealed interface VisibleMedia {
    val id: String
    val trackIndex: Int
    val trackId: String
    val startMs: Long
    val durationMs: Long
    val sourceStartMs: Long
    val opacity: Float

    data class Video(
        override val id: String,
        override val trackIndex: Int,
        override val trackId: String,
        override val startMs: Long,
        override val durationMs: Long,
        override val sourceStartMs: Long,
        override val opacity: Float,
        val sourcePath: String,
        val sourceEndMs: Long,
        val sourceTotalDurationMs: Long,
        val speed: Float,
        val volume: Float,
        val muted: Boolean,
        val filters: List<RustVideoEffectSnapshot>,
        val masks: List<RustMaskEffect> = emptyList(),
        val keyframes: RustKeyframeCurve = RustKeyframeCurve(),
        val blendMode: RustBlendMode = RustBlendMode.Normal,
    ) : VisibleMedia

    data class Text(
        override val id: String,
        override val trackIndex: Int,
        override val trackId: String,
        override val startMs: Long,
        override val durationMs: Long,
        override val sourceStartMs: Long,
        override val opacity: Float,
        val text: String,
        val style: RustTextStyleSnapshot,
    ) : VisibleMedia

    data class Subtitle(
        override val id: String,
        override val trackIndex: Int,
        override val trackId: String,
        override val startMs: Long,
        override val durationMs: Long,
        override val sourceStartMs: Long,
        override val opacity: Float,
        val text: String,
        val fontPath: String?,
    ) : VisibleMedia
}

private fun collectVisibleMedia(
    snapshot: RustProjectSnapshot?,
    playheadMs: Long,
): List<VisibleMedia> {
    if (snapshot == null) return emptyList()

    val playheadUs = playheadMs * 1000L
    val tracks = snapshot.timeline.tracks
    val timelineEndUs = tracks.flatMap { it.clips }
        .maxOfOrNull { it.timelineStartUs + it.timelineDurationUs } ?: 0L

    val visibleMedia = mutableListOf<VisibleMedia>()

    tracks.forEachIndexed { trackIndex, track ->
        if (track.muted) return@forEachIndexed

        track.clips.forEach { clip ->
            val clipStartUs = clip.timelineStartUs
            val clipEndUs = clipStartUs + clip.timelineDurationUs

            // Inclusive at the exact end only for the timeline's final
            // clip (playhead resting there shows its last frame instead of
            // the placeholder). At intermediate boundaries the next clip
            // must win immediately: inclusive ends there made primary flip
            // back to the previous clip whenever playback emitted the
            // boundary timestamp, oscillating across the boundary forever.
            val atClipEnd = playheadUs == clipEndUs
            if (playheadUs < clipStartUs || playheadUs > clipEndUs ||
                (atClipEnd && clipEndUs < timelineEndUs)
            ) return@forEach

            when (val kind = clip.kind) {
                is RustVideoClipKind -> {
                    visibleMedia.add(visibleVideoOf(clip, trackIndex, track.id, kind))
                }
                is RustTextClipKind -> {
                    visibleMedia.add(
                        VisibleMedia.Text(
                            id = clip.id,
                            trackIndex = trackIndex,
                            trackId = track.id,
                            startMs = clip.timelineStartUs / 1000L,
                            durationMs = clip.timelineDurationUs / 1000L,
                            sourceStartMs = clip.sourceStartUs / 1000L,
                            opacity = clip.opacity,
                            text = kind.text,
                            style = kind.style,
                        )
                    )
                }
                is RustSubtitleClipKind -> {
                    val text = try {
                        RustCoreSession.subtitleTextAt(kind.sourcePath, playheadUs)
                    } catch (_: Exception) {
                        null
                    }
                    if (text != null) {
                        visibleMedia.add(
                            VisibleMedia.Subtitle(
                                id = clip.id,
                                trackIndex = trackIndex,
                                trackId = track.id,
                                startMs = clip.timelineStartUs / 1000L,
                                durationMs = clip.timelineDurationUs / 1000L,
                                sourceStartMs = clip.sourceStartUs / 1000L,
                                opacity = clip.opacity,
                                text = text,
                                fontPath = kind.fontPath,
                            )
                        )
                    }
                }
                else -> {}
            }
        }
    }

    return visibleMedia.sortedBy { it.trackIndex }
}

private fun visibleVideoOf(
    clip: RustClipSnapshot,
    trackIndex: Int,
    trackId: String,
    kind: RustVideoClipKind,
): VisibleMedia.Video = VisibleMedia.Video(
    id = clip.id,
    trackIndex = trackIndex,
    trackId = trackId,
    startMs = clip.timelineStartUs / 1000L,
    durationMs = clip.timelineDurationUs / 1000L,
    sourceStartMs = clip.sourceStartUs / 1000L,
    opacity = clip.opacity,
    sourcePath = kind.sourcePath,
    sourceEndMs = clip.sourceEndUs / 1000L,
    sourceTotalDurationMs = clip.sourceTotalDurationUs / 1000L,
    speed = clip.speed.toFloat(),
    volume = clip.volume,
    muted = clip.muted,
    filters = kind.filters,
    masks = kind.masks,
    keyframes = clip.keyframes,
    blendMode = clip.blendMode,
)

private data class TransformValues(
    val scale: Float,
    val scaleY: Float,
    val tx: Float,
    val ty: Float,
    val rot: Float,
)

private fun clipTransformModifier(
    tv: TransformValues,
    viewportSize: IntSize,
): Modifier = Modifier.graphicsLayer {
    scaleX = tv.scale
    scaleY = tv.scaleY
    translationX = tv.tx * viewportSize.width
    translationY = tv.ty * viewportSize.height
    rotationZ = tv.rot
}

/**
 * The filters the platform can draw exactly, on the surface that shows the
 * video: the colour matrix of the enabled ones, and the clip's opacity. The
 * composite route draws the rest.
 */
private fun surfaceEffectsModifier(
    filters: List<RustVideoEffectSnapshot>,
    clipOpacity: Float,
): Modifier {
    var modifier: Modifier = Modifier
    // A colour matrix is a paint filter, not a layer property: apply it by
    // drawing the content into an offscreen layer that carries the filter.
    val matrix = colorMatrixOf(filters.map { it.filter })
    if (matrix != null) {
        val filter = ColorFilter.colorMatrix(matrix)
        modifier = modifier.drawWithCache {
            val paint = Paint().apply { colorFilter = filter }
            onDrawWithContent {
                drawIntoCanvas { canvas ->
                    canvas.saveLayer(androidx.compose.ui.geometry.Rect(Offset.Zero, size), paint)
                    drawContent()
                    canvas.restore()
                }
            }
        }
    }
    if (clipOpacity < 0.999f) {
        modifier = modifier.graphicsLayer { alpha = clipOpacity.coerceIn(0f, 1f) }
    }
    return modifier
}

private fun findTransformFilter(filters: List<RustVideoEffectSnapshot>): RustTransformFilterSnapshot? {
    return filters
        .filter { it.enabled }
        .mapNotNull { it.filter as? RustTransformFilterSnapshot }
        .firstOrNull()
}

@Composable
fun EditorVideoPreview(
    snapshot: RustProjectSnapshot?,
    playheadMs: Long,
    isPlaying: Boolean,
    onPlayingChange: (Boolean) -> Unit,
    onPlayheadChange: (Long) -> Unit,
    onPlaybackPlayhead: ((Long) -> Unit)? = null,
    modifier: Modifier = Modifier,
    thumbnailFallback: ImageData? = null,
    onVisualTransformChange: ((scale: Float, translateX: Float, translateY: Float) -> Unit)? = null,
    initialVisualScale: Float = defaultOf(KeyframeParams.TRANSFORM_SCALE),
    initialVisualTranslateX: Float = defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_X),
    initialVisualTranslateY: Float = defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_Y),
    selectedClipId: String? = null,
    transformFilter: RustTransformFilterSnapshot? = null,
    onTransformChanged: ((scale: Float, translateX: Float, translateY: Float, rotate: Float) -> Unit)? = null,
    onCommitTransform: (() -> Unit)? = null,
    onDragStart: (() -> Unit)? = null,
    autoKeyframeEnabled: Boolean = false,
    onSetKeyframe: ((clipId: String, playheadMs: Long, scale: Float, tx: Float, ty: Float, rot: Float) -> Unit)? = null,
    onTextClipSelected: ((clipId: String) -> Unit)? = null,
    onTextPositionChanged: ((clipId: String, positionX: Float, positionY: Float) -> Unit)? = null,
    onTextFontSizeChanged: ((clipId: String, fontSize: Float) -> Unit)? = null,
    onTextDragStart: (() -> Unit)? = null,
    onTextDragEnd: (() -> Unit)? = null,
    onCropChanged: ((clipId: String, left: Float, top: Float, right: Float, bottom: Float) -> Unit)? = null,
    onCropDragStart: (() -> Unit)? = null,
    onCropDragEnd: (() -> Unit)? = null,
    onMaskChanged: ((clipId: String, index: Int, mask: RustMaskEffect) -> Boolean)? = null,
    onMaskDragStart: (() -> Unit)? = null,
    onMaskDragEnd: (() -> Unit)? = null,
    onMaskDragCancel: (() -> Unit)? = null,
) {
    val settingsRepository: SettingsRepository<AppSettings> = koinInject()
    val settings by settingsRepository.flow.collectAsState(settingsRepository.schema.default)
    val store: RustProjectStore = koinInject()
    // Not remembered: the panel composes before the Rust session exists
    // (project loading is async), and caching that first null would leave
    // text shaping without a session for the panel's whole life. Reading
    // it per recomposition picks the session up on the snapshot change
    // that accompanies its creation.
    val previewSession = store.currentSessionOrNull()
    val playerState = rememberVideoPlayerState()

    val visibleMedia = remember(snapshot, playheadMs) {
        collectVisibleMedia(snapshot, playheadMs)
    }

    val videosByZ = visibleMedia.filterIsInstance<VisibleMedia.Video>().sortedBy { it.trackIndex }
    val primaryVideo = videosByZ.maxByOrNull { it.trackIndex }
    val textOverlays = visibleMedia.filterIsInstance<VisibleMedia.Text>()

    val selectedClip = remember(snapshot, selectedClipId) {
        snapshot?.timeline?.tracks?.flatMap { it.clips }?.find { it.id == selectedClipId }
    }
    val selectedCropFilter = remember(selectedClip) {
        val video = selectedClip?.kind as? RustVideoClipKind
        video?.filters
            ?.firstOrNull { it.enabled && it.filter is RustCropFilterSnapshot }
            ?.filter as? RustCropFilterSnapshot
    }
    val selectedMasks = remember(selectedClip) {
        (selectedClip?.kind as? RustVideoClipKind)?.masks.orEmpty()
    }
    val shapeMasks = remember(selectedMasks) {
        selectedMasks.withIndex().filter { (_, mask) ->
            mask.enabled && mask.source is RustShapeMaskSource
        }
    }
    val canEditMasks = shapeMasks.isNotEmpty() && selectedClipId != null && selectedClipId == primaryVideo?.id
    var maskEditing by remember(selectedClipId) { mutableStateOf(false) }
    val canEditCrop = selectedCropFilter != null && selectedClipId != null && selectedClipId == primaryVideo?.id
    // Explicit mode: while it is on, the scrub frame is grabbed without the
    // crop filter so the box sits over the whole image and the user can see
    // what is being cut away.
    var cropEditing by remember(selectedClipId) { mutableStateOf(false) }

    val primaryVideoPath = primaryVideo?.sourcePath
    var primaryVideoUri by remember(primaryVideoPath) { mutableStateOf<String?>(null) }
    val canPlayPrimary = !primaryVideoUri.isNullOrBlank()
    val primarySpeed = primaryVideo?.speed ?: 1f
    val primaryTrackGain = snapshot?.timeline?.tracks
        ?.firstOrNull { t -> t.clips.any { it.id == primaryVideo?.id } }?.gain ?: 1f
    val primaryVolume = if (primaryVideo?.muted == true) 0f
        else (primaryVideo?.volume ?: defaultOf(KeyframeParams.VOLUME)) * primaryTrackGain

    val audioMedia = remember(snapshot, playheadMs) {
        val playheadUs = playheadMs * 1000L
        snapshot?.timeline?.tracks
            ?.filter { it.kind == RustTrackKind.Audio && !it.muted }
            ?.flatMap { track -> track.clips.map { it to track.gain } }
            ?.mapNotNull { (clip, trackGain) ->
                if (clip.muted || clip.volume <= 0f) return@mapNotNull null
                val audio = clip.kind as? RustAudioClipKind ?: return@mapNotNull null
                Triple(clip.id, audio.sourcePath, clip.volume * trackGain)
            }
            ?.find { (id, _, _) ->
                val track = snapshot.timeline.tracks.find { t -> t.clips.any { it.id == id } }
                track?.clips?.any { c ->
                    c.id == id &&
                            playheadUs >= c.timelineStartUs &&
                            playheadUs < c.timelineStartUs + c.timelineDurationUs
                } ?: false
            }
    }

    val audioSourcePath = audioMedia?.second
    val audioPlaybackUri = audioSourcePath?.let { normalizeMediaUriForPlayback(it) }
    val canPlayAudio = !audioPlaybackUri.isNullOrBlank()
    val audioVolume = audioMedia?.third ?: 1f

    var fullFileDurationMs by remember { mutableLongStateOf(0L) }
    var primaryPlayerDurationMs by remember { mutableLongStateOf(0L) }
    var stillPlayRequested by remember { mutableStateOf(false) }
    var lastLoadedPath by remember { mutableStateOf<String?>(null) }
    var playerReady by remember { mutableStateOf(false) }
    var compositeFrame by remember { mutableStateOf<ImageData?>(null) }
    var compositePlayheadUs by remember { mutableLongStateOf(Long.MIN_VALUE) }
    var prerollPending by remember { mutableStateOf(false) }
    var wasPlaying by remember { mutableStateOf(false) }
    var prefetchLead by remember { mutableLongStateOf(1L) }
    var prefetchStride by remember { mutableLongStateOf(1L) }
    var previewFailure by remember { mutableStateOf<String?>(null) }
    var audioFileDurationMs by remember { mutableLongStateOf(0L) }
    var lastLoadedAudioPath by remember { mutableStateOf<String?>(null) }
    var audioPlayerReady by remember { mutableStateOf(false) }
    val audioPlayerState = rememberVideoPlayerState()

    val hasVideoLayer = videosByZ.isNotEmpty()
    val surfaceReady = canPlayPrimary && lastLoadedPath == primaryVideoPath

    // The native player already shows one plain video clip, hardware decoded,
    // and Compose draws the text overlays on top of it. The Rust composite is
    // only for what neither can do: stacked videos, filters, masks, blend, or
    // opacity - and it is drawn ON TOP of the surface, so asking for it when it
    // is not needed covers a crisp frame with a soft one.
    // Overlay text is shaped by the Rust text stack and drawn here as paths, so
    // it no longer holds a scene on the composite route.
    val nativeRouteSuffices = videosByZ.size <= 1 &&
        videosByZ.none { video ->
            video.masks.isNotEmpty() ||
                video.blendMode != RustBlendMode.Normal ||
                video.filters.any { it.enabled && filterNeedsRust(it.filter) }
        }
    // A surface that cannot show the video leaves the composite as the only
    // path that can, so it stays until the surface is ready. On wasm the
    // surface is a DOM <video> interop element placed behind the Compose
    // canvas (z-index -1), where this panel's opaque black background covers
    // it completely, and interop elements do not follow the panel's
    // graphicsLayer transforms — so the Rust composite is the preview route
    // there unconditionally. The hidden surface still plays for audio.
    // Curved text only exists in the Rust renderer (the shaped-overlay path
    // has no arc layout), so it must take the composite route to show at all.
    val hasCurvedText = textOverlays.any { kotlin.math.abs(it.style.curveRadius) >= 0.5f }
    val wantsComposite =
        isWasmPlatform || !nativeRouteSuffices || (hasVideoLayer && !surfaceReady) || hasCurvedText

    // The surface can stand in for the composite when the scene is a
    // single video layer whose effects it draws itself (transform via
    // graphicsLayer, colour via matrix): the same eligibility as the
    // native route, plus transform, which the native gate sends to Rust.
    val surfaceCanRepresentScene = surfaceReady && !isWasmPlatform && !hasCurvedText &&
        videosByZ.size == 1 &&
        videosByZ.single().let { video ->
            video.masks.isEmpty() &&
                video.blendMode == RustBlendMode.Normal &&
                video.filters.none {
                    it.enabled && filterNeedsRust(it.filter) &&
                        it.filter !is RustTransformFilterSnapshot
                }
        }


    var visualScale by remember { mutableFloatStateOf(initialVisualScale) }
    var visualTranslateX by remember { mutableFloatStateOf(initialVisualTranslateX) }
    var visualTranslateY by remember { mutableFloatStateOf(initialVisualTranslateY) }
    var isInteracting by remember { mutableStateOf(false) }
    var overlayDragActive by remember { mutableStateOf(false) }
    val zoomed = visualScale != defaultOf(KeyframeParams.TRANSFORM_SCALE) ||
        visualTranslateX != defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_X) ||
        visualTranslateY != defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_Y)

    LaunchedEffect(initialVisualScale, initialVisualTranslateX, initialVisualTranslateY) {
        visualScale = initialVisualScale
        visualTranslateX = initialVisualTranslateX
        visualTranslateY = initialVisualTranslateY
    }

    val clipKey = selectedClipId
    var renderScale by remember(clipKey) { mutableFloatStateOf(transformFilter?.scale ?: defaultOf(KeyframeParams.TRANSFORM_SCALE)) }
    var renderTranslateX by remember(clipKey) { mutableFloatStateOf(transformFilter?.translateX ?: defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_X)) }
    var renderTranslateY by remember(clipKey) { mutableFloatStateOf(transformFilter?.translateY ?: defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_Y)) }
    var renderRotate by remember(clipKey) { mutableFloatStateOf(transformFilter?.rotate ?: defaultOf(KeyframeParams.TRANSFORM_ROTATE)) }

    LaunchedEffect(transformFilter) {
        if (transformFilter != null) {
            renderScale = transformFilter.scale
            renderTranslateX = transformFilter.translateX
            renderTranslateY = transformFilter.translateY
            renderRotate = transformFilter.rotate
        }
    }

    val currentPlayheadMs by rememberUpdatedState(playheadMs)
    val currentCanPlayPrimary by rememberUpdatedState(canPlayPrimary)

    // Playback-loop emissions go through a non-snapping setter: routing them
    // through the scrub seek snaps ticks near clip edges back onto the edge,
    // which the loop then reads as an external seek and re-anchors to,
    // pinning playback at the clip start (audio keeps playing over a frozen
    // first frame).
    val playbackEmit by rememberUpdatedState(onPlaybackPlayhead ?: onPlayheadChange)
    val currentAutoKeyframeEnabled by rememberUpdatedState(autoKeyframeEnabled)
    val currentOnSetKeyframe by rememberUpdatedState(onSetKeyframe)
    val previewFrameStepUs = remember(snapshot?.exportProfile?.fps) {
        val fps = snapshot?.exportProfile?.fps ?: 30.0
        if (fps in 1.0..240.0) (1_000_000.0 / fps).roundToLong().coerceAtLeast(1L) else 33_333L
    }
    val previewScope = rememberCoroutineScope()
    val previewQueue = remember {
        CompositePreviewQueue(previewScope, ExistingRustCompositeBackend())
    }
    DisposableEffect(previewQueue) {
        onDispose { previewScope.launch { previewQueue.closeAndJoin() } }
    }

    fun syncVisualTransform() {
        if (onVisualTransformChange != null && (visualScale != defaultOf(KeyframeParams.TRANSFORM_SCALE) || visualTranslateX != defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_X) || visualTranslateY != defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_Y))) {
            onVisualTransformChange(visualScale, visualTranslateX, visualTranslateY)
        }
    }

    var viewportSize by remember { mutableStateOf(IntSize.Zero) }

    fun commitTransform() {
        onCommitTransform?.invoke()
    }

    fun playStillForDisplay() {
        if (!stillPlayRequested) {
            playerState.play()
            stillPlayRequested = true
        }
    }

    LaunchedEffect(audioSourcePath, audioPlaybackUri) {
        if (audioSourcePath != null && canPlayAudio && audioSourcePath != lastLoadedAudioPath) {
            audioPlayerReady = false
            audioFileDurationMs = 0L
            lastLoadedAudioPath = audioSourcePath

            audioPlayerState.openUri(audioPlaybackUri, InitialPlayerState.PAUSE)

            var attempts = 0
            while (attempts < 40) {
                val dur = audioPlayerState.metadata.duration
                if (dur != null && dur > 0L) {
                    audioFileDurationMs = dur
                    break
                }
                delay(100)
                attempts++
            }

            audioPlayerReady = true
        }

        if (audioSourcePath == null || !canPlayAudio) {
            audioPlayerReady = false
            audioFileDurationMs = 0L
            lastLoadedAudioPath = null
            audioPlayerState.pause()
        }
    }

    LaunchedEffect(audioVolume) {
        audioPlayerState.volume = audioVolume.coerceIn(0f, 1f)
    }

    LaunchedEffect(primaryVideoPath) {
        if (primaryVideoPath != null && primaryVideoPath != lastLoadedPath) {
            playerReady = false
            fullFileDurationMs = 0L
            primaryPlayerDurationMs = 0L
            stillPlayRequested = false
            lastLoadedPath = primaryVideoPath
            primaryVideoUri = null

            val uri = normalizeMediaUriForPlayback(primaryVideoPath)
            primaryVideoUri = uri

            if (!uri.isNullOrBlank()) {
                playerState.openUri(uri, InitialPlayerState.PAUSE)

                if (isStillImagePath(primaryVideoPath)) {
                    if (primaryVideo != null) {
                        fullFileDurationMs = maxOf(primaryVideo.sourceTotalDurationMs, primaryVideo.sourceEndMs)
                    }
                    playerReady = true
                } else {
                    var attempts = 0
                    while (attempts < 40) {
                        val dur = playerState.metadata.duration
                        if (dur != null && dur > 0L) {
                            primaryPlayerDurationMs = dur
                            fullFileDurationMs = dur
                            break
                        }
                        delay(100)
                        attempts++
                    }

                    if (fullFileDurationMs <= 0L && primaryVideo != null) {
                        fullFileDurationMs = maxOf(primaryVideo.sourceTotalDurationMs, primaryVideo.sourceEndMs)
                    }

                    playerReady = true
                }
            } else {
                playerReady = false
            }
        }

        if (primaryVideoPath == null) {
            playerReady = false
            fullFileDurationMs = 0L
            primaryPlayerDurationMs = 0L
            stillPlayRequested = false
            lastLoadedPath = null
            primaryVideoUri = null
            playerState.pause()
        }
    }

    LaunchedEffect(primarySpeed) {
        playerState.playbackSpeed = primarySpeed.coerceIn(0.25f, 4f)
    }
    LaunchedEffect(primaryVolume) {
        playerState.volume = primaryVolume.coerceIn(0f, 1f)
    }

    val audioClip = audioMedia?.let { (id, _, vol) ->
        val playheadUs = playheadMs * 1000L
        snapshot?.timeline?.tracks
            ?.filter { it.kind == RustTrackKind.Audio && !it.muted }
            ?.flatMap { it.clips }
            ?.filter { playheadUs >= it.timelineStartUs && playheadUs < it.timelineStartUs + it.timelineDurationUs }
            ?.mapNotNull { clip ->
                if (clip.muted || clip.volume <= 0f) return@mapNotNull null
                val audio = clip.kind as? RustAudioClipKind ?: return@mapNotNull null
                Triple(clip.id, audio, clip)
            }
            ?.firstOrNull()
            ?.let { (_, audio, clip) ->
                AudioClipInfo(clip.id, clip.timelineStartUs / 1000L, clip.timelineDurationUs / 1000L, clip.sourceStartUs / 1000L, clip.speed.toFloat())
            }
    }

    LaunchedEffect(isPlaying, wantsComposite) {
        if (isPlaying && !wasPlaying) {
            prerollPending = wantsComposite
        }
        wasPlaying = isPlaying
    }

    LaunchedEffect(
        isPlaying,
        primaryVideo?.id,
        audioClip?.id,
        playerReady,
        audioPlayerReady,
        fullFileDurationMs,
        primaryPlayerDurationMs,
        playerState.duration,
        audioFileDurationMs,
    ) {
        if (!isPlaying) {
            // A still's surface only shows its frame while play is
            // requested (the paused-scrub path below owns that); pausing
            // it here blanks the preview whenever this effect relaunches
            // alone (e.g. the player's duration landing after prepare).
            val stillPrimary = primaryVideo?.let { isStillImagePath(it.sourcePath) } == true
            if (!stillPrimary) playerState.pause()
            audioPlayerState.pause()
            return@LaunchedEffect
        }

        if (primaryVideo == null) {
            prerollPending = false
            playerState.pause()
            val audioC = audioClip
            if (audioC == null) {
                // No video or audio clip under the playhead (gap between
                // clips, or a text-only tail past the last video): advance
                // by wall clock until a clip takes over (effect keys
                // relaunch this when primaryVideo/audioClip change) or the
                // timeline ends. Bouncing here strands Play forever at
                // clip boundaries.
                val timelineEndMs = snapshot?.timeline?.tracks
                    ?.flatMap { it.clips }
                    ?.maxOfOrNull { it.timelineStartUs + it.timelineDurationUs }
                    ?.div(1000L) ?: playheadMs
                if (playheadMs >= timelineEndMs) {
                    onPlayingChange(false)
                    audioPlayerState.pause()
                    return@LaunchedEffect
                }
                var anchorMs = playheadMs
                var anchorMark = TimeSource.Monotonic.markNow()
                var lastEmittedGapMs = playheadMs
                var gapTicks = 0
                while (isActive) {
                    delay(33)
                    gapTicks++
                    var expectedGapMs = anchorMs + anchorMark.elapsedNow().inWholeMilliseconds
                    val externalGapMs = currentPlayheadMs
                    if (gapTicks > 5 && externalGapMs != lastEmittedGapMs &&
                        kotlin.math.abs(externalGapMs - expectedGapMs) > 250L
                    ) {
                        anchorMs = externalGapMs
                        anchorMark = TimeSource.Monotonic.markNow()
                        expectedGapMs = externalGapMs
                    }
                    if (expectedGapMs >= timelineEndMs) {
                        playbackEmit(timelineEndMs)
                        onPlayingChange(false)
                        audioPlayerState.pause()
                        break
                    }
                    lastEmittedGapMs = expectedGapMs
                    playbackEmit(expectedGapMs)
                }
                return@LaunchedEffect
            }
            if (!canPlayAudio || !audioPlayerReady || audioFileDurationMs <= 0L) {
                onPlayingChange(false)
                playerState.pause()
                audioPlayerState.pause()
                return@LaunchedEffect
            }

            val audioStartMs = audioC.startMs
            val audioEndMs = audioC.startMs + audioC.durationMs
            if (playheadMs < audioStartMs || playheadMs >= audioEndMs) {
                onPlayingChange(false)
                playerState.pause()
                audioPlayerState.pause()
                return@LaunchedEffect
            }

            val audioOffset = playheadMs - audioStartMs
            val audioSourceTimeMs = audioC.sourceStartMs + (audioOffset * audioC.speed).toLong()
            seekToPosition(audioPlayerState, audioSourceTimeMs, audioFileDurationMs, 999f, 100)
            audioPlayerState.play()

            var lastEmittedMs = playheadMs
            var ticks = 0
            val safeSpeed = audioC.speed.takeIf { it > 0.01f } ?: 1f
            while (isActive) {
                delay(33)
                ticks++
                // Follow the player's own clock, not wall time: while the
                // decoder buffers (open, seek, CPU contention) the playhead
                // holds still with the frame on screen instead of racing
                // ahead of it and then jumping.
                val playerSourceMs = (audioPlayerState.currentTime * 1000.0).toLong()
                var expectedMs = if (playerSourceMs >= audioC.sourceStartMs &&
                    playerSourceMs <= audioFileDurationMs * 2L
                ) {
                    audioStartMs + ((playerSourceMs - audioC.sourceStartMs) / safeSpeed).toLong()
                } else {
                    lastEmittedMs
                }
                val externalMs = currentPlayheadMs
                // Startup grace (see the main loop): ignore the master's
                // stale pre-seek position instead of jumping backward.
                if (!audioPlayerState.isPlaying && externalMs == lastEmittedMs &&
                    (kotlin.math.abs(expectedMs - lastEmittedMs) > 250L || expectedMs < lastEmittedMs)
                ) {
                    expectedMs = lastEmittedMs
                    if (ticks % 15 == 0 && !audioPlayerState.isLoading) {
                        seekToPosition(
                            audioPlayerState,
                            audioC.sourceStartMs + ((lastEmittedMs - audioStartMs) * safeSpeed).toLong(),
                            audioFileDurationMs,
                            999f,
                            0,
                        )
                        audioPlayerState.play()
                    }
                }
                if (ticks > 5 && externalMs != lastEmittedMs && kotlin.math.abs(externalMs - expectedMs) > 250L) {
                    // Scrubbed externally during playback: re-anchor the loop
                    // and seek the audio player to the new position.
                    expectedMs = externalMs
                    if (externalMs in audioStartMs until audioEndMs) {
                        val audioOffset = externalMs - audioStartMs
                        seekToPosition(
                            audioPlayerState,
                            audioC.sourceStartMs + (audioOffset * audioC.speed).toLong(),
                            audioFileDurationMs,
                            999f,
                            0,
                        )
                    }
                }
                if (ticks > 5 && externalMs == lastEmittedMs &&
                    expectedMs >= audioEndMs - 250L && !audioPlayerState.isPlaying &&
                    !audioPlayerState.isLoading
                ) {
                    expectedMs = audioEndMs
                }
                val newPlayhead = expectedMs

                if (ticks % 15 == 0 && newPlayhead in audioStartMs until (audioEndMs - 300L) &&
                    !audioPlayerState.isPlaying
                ) {
                    audioPlayerState.play()
                }

                if (newPlayhead >= audioEndMs) {
                    val timelineEndMs = snapshot?.timeline?.tracks
                        ?.flatMap { it.clips }
                        ?.maxOfOrNull { it.timelineStartUs + it.timelineDurationUs }
                        ?.div(1000L) ?: audioEndMs
                    if (audioEndMs < timelineEndMs) {
                        // Timeline continues past this audio clip: step over
                        // the boundary and let the relaunch take the next
                        // clip (or the gap loop), still playing.
                        playbackEmit(audioEndMs + 1L)
                    } else {
                        playbackEmit(audioEndMs)
                        onPlayingChange(false)
                        playerState.pause()
                        audioPlayerState.pause()
                    }
                    break
                }

                lastEmittedMs = newPlayhead
                playbackEmit(newPlayhead)
            }
            return@LaunchedEffect
        }

        // The surface player is only a usable master clock when it reports
        // a real duration for a timed clip. Still images have no clock at
        // all, and a surface that cannot open the file (unsupported codec,
        // blank URI) never advances either; both fall through to the
        // wall-clock master below (or the separate-audio master when one
        // is playing) instead of pinning the playhead at the clip start
        // while VM still believes playback is running.
        val primaryIsStill = isStillImagePath(primaryVideo.sourcePath)
        // A clip boundary can switch the primary path: its URI is briefly
        // null while the load effect reopens it. Wait for that instead of
        // cancelling playback intent (which parked playback at boundaries)
        // or playing the previous clip's still-loaded media. Exit early
        // once loading has settled on this path with a blank URI so an
        // unplayable surface does not stall playback for the full wait.
        var uriWaits = 0
        while (isActive && !currentCanPlayPrimary && uriWaits < 50 &&
            !(lastLoadedPath == primaryVideoPath && !playerReady)
        ) {
            delay(100)
            uriWaits++
        }
        var hasTimedSurface = false
        if (!primaryIsStill) {
            hasTimedSurface = currentCanPlayPrimary &&
                (primaryPlayerDurationMs > 0L || playerState.duration > 0.0)

            // Not ready yet (duration probe still running at open): return
            // without cancelling playback intent. playerReady and
            // fullFileDurationMs are effect keys, so this relaunches and starts
            // playing as soon as the player reports its duration instead of
            // silently dropping an early play tap.
            if (currentCanPlayPrimary && (!playerReady || fullFileDurationMs <= 0L)) {
                playerState.pause()
                audioPlayerState.pause()
                return@LaunchedEffect
            }
        }

        val clipEndMs = primaryVideo.startMs + primaryVideo.durationMs
        val offsetInClip = playheadMs - primaryVideo.startMs
        val sourceTimeMs = primaryVideo.sourceStartMs + (offsetInClip * primaryVideo.speed).toLong()

        val audioStartMs = audioClip?.startMs
        val audioEndMs = audioClip?.let { it.startMs + it.durationMs }
        val audioSpeed = audioClip?.speed ?: 1f
        val audioSourceStartMs = audioClip?.sourceStartMs ?: 0L

        // Split import puts a captioned twin on the audio track from the
        // same file, aligned. Playing it through a second player means two
        // full decode pipelines for one file competing for CPU (audible
        // stutter, clock lag). When the clips are still aligned twins,
        // take the audio through the video player itself (its volume is 0
        // by construction in that case) and never start the second player.
        val singlePlayerAudio = hasTimedSurface && audioClip != null && audioSourcePath != null &&
            audioSourcePath == primaryVideo.sourcePath &&
            kotlin.math.abs(audioClip.sourceStartMs - primaryVideo.sourceStartMs) < 250L &&
            kotlin.math.abs(audioClip.startMs - primaryVideo.startMs) < 250L
        if (singlePlayerAudio) {
            playerState.volume = audioVolume.coerceIn(0f, 1f)
        }

        if (hasTimedSurface) {
            seekToPosition(playerState, sourceTimeMs, fullFileDurationMs, 999f, 100)
        } else if (primaryIsStill && currentCanPlayPrimary) {
            // No seek exists for a still, but the surface only prepares
            // and shows its frame once play is requested; the wall clock
            // below (not this player's frozen clock) masters playback.
            playStillForDisplay()
        } else {
            playerState.pause()
        }

        val audioSeeked = !singlePlayerAudio && audioSourcePath != null && canPlayAudio &&
            audioStartMs != null && audioEndMs != null && audioPlayerReady && audioFileDurationMs > 0L &&
            playheadMs >= audioStartMs && playheadMs < audioEndMs
        if (audioSeeked) {
            val audioOffset = playheadMs - audioStartMs!!
            val audioSourceTimeMs = audioSourceStartMs + (audioOffset * audioSpeed).toLong()
            seekToPosition(audioPlayerState, audioSourceTimeMs, audioFileDurationMs, 999f, 100)
        } else {
            audioPlayerState.pause()
        }

        if (prerollPending && wantsComposite) {
            prerollPending = false
            val dueUs = (playheadMs * 1000L / previewFrameStepUs) * previewFrameStepUs
            val started = TimeSource.Monotonic.markNow()
            while (isActive && started.elapsedNow().inWholeMilliseconds < 500L &&
                !previewQueue.hasFrames(
                    dueUs + prefetchLead * previewFrameStepUs,
                    previewFrameStepUs * prefetchStride,
                    6,
                )
            ) {
                delay(25)
            }
        }

        if (hasTimedSurface) {
            playerState.play()
        }
        if (audioSeeked) {
            audioPlayerState.play()
        }

        var lastEmittedMs = playheadMs
        var ticks = 0
        val safeSpeed = primaryVideo.speed.takeIf { it > 0.01f } ?: 1f
        var wallAnchorMs = playheadMs
        var wallMark = TimeSource.Monotonic.markNow()
        var lastMasterSourceMs = Long.MIN_VALUE
        var masterFrozenTicks = 0
        var lastAudioMasterMs = Long.MIN_VALUE
        var audioFrozenTicks = 0
        var wallClockFallback = false

        while (isActive) {
            delay(33)
            ticks++

            // Follow the master player's clock (see the audio-only loop):
            // with a separate audio track playing, audio is the master
            // (the audio device clock does not drift) and the video player
            // follows it below; embedded-only audio shares the video
            // player's clock already. Buffering on the master side pauses
            // the playhead with the frame on screen instead of racing it.
            val separateAudio = !singlePlayerAudio && audioSourcePath != null && canPlayAudio && audioClip != null &&
                audioPlayerReady && audioFileDurationMs > 0L &&
                audioStartMs != null && audioEndMs != null
            val masterSourceMs = if (separateAudio) {
                (audioPlayerState.currentTime * 1000.0).toLong()
            } else {
                (playerState.currentTime * 1000.0).toLong()
            }
            val ac = audioClip
            val wallClockMaster = !separateAudio && !hasTimedSurface
            if (playerState.isPlaying) stillPlayRequested = false
            if (!separateAudio && hasTimedSurface && !wallClockFallback && !playerState.isLoading) {
                if (masterSourceMs == lastMasterSourceMs) {
                    masterFrozenTicks++
                } else {
                    masterFrozenTicks = 0
                    lastMasterSourceMs = masterSourceMs
                }
                if (masterFrozenTicks > 75) {
                    wallClockFallback = true
                    wallAnchorMs = lastEmittedMs
                    wallMark = TimeSource.Monotonic.markNow()
                    val srcOffset = lastEmittedMs - primaryVideo.startMs
                    seekToPosition(
                        playerState,
                        primaryVideo.sourceStartMs + (srcOffset * safeSpeed).toLong(),
                        fullFileDurationMs,
                        999f,
                        0,
                    )
                    playerState.play()
                }
            }
            if (separateAudio && primaryIsStill && !wallClockFallback && !audioPlayerState.isLoading) {
                if (masterSourceMs == lastAudioMasterMs) {
                    audioFrozenTicks++
                } else {
                    audioFrozenTicks = 0
                    lastAudioMasterMs = masterSourceMs
                }
                if (audioFrozenTicks > 75) {
                    wallClockFallback = true
                    wallAnchorMs = lastEmittedMs
                    wallMark = TimeSource.Monotonic.markNow()
                    val acNow = ac
                    if (acNow != null && lastEmittedMs in acNow.startMs until (acNow.startMs + acNow.durationMs)) {
                        val acSpeedNow = acNow.speed.takeIf { it > 0.01f } ?: 1f
                        seekToPosition(
                            audioPlayerState,
                            acNow.sourceStartMs + ((lastEmittedMs - acNow.startMs) * acSpeedNow).toLong(),
                            audioFileDurationMs,
                            999f,
                            0,
                        )
                        audioPlayerState.play()
                    }
                }
            }
            val effectiveWallClock = wallClockMaster || wallClockFallback
            var newPlayhead = when {
                wallClockFallback && primaryIsStill ->
                    wallAnchorMs + wallMark.elapsedNow().inWholeMilliseconds
                separateAudio && ac != null && masterSourceMs >= ac.sourceStartMs &&
                    masterSourceMs <= audioFileDurationMs * 2L -> {
                    val acSpeed = ac.speed.takeIf { it > 0.01f } ?: 1f
                    ac.startMs + ((masterSourceMs - ac.sourceStartMs) / acSpeed).toLong()
                }
                effectiveWallClock ->
                    wallAnchorMs + wallMark.elapsedNow().inWholeMilliseconds
                !separateAudio && masterSourceMs >= primaryVideo.sourceStartMs &&
                    masterSourceMs <= fullFileDurationMs * 2L ->
                    primaryVideo.startMs + ((masterSourceMs - primaryVideo.sourceStartMs) / safeSpeed).toLong()
                else -> lastEmittedMs
            }

            val externalMs = currentPlayheadMs
            // Startup grace: right after the entry seek the master player
            // may still report its pre-seek position (0) while it is not
            // playing yet, which must not drag the playhead backward. Hold
            // the emitted position and reseek the audio master to it until
            // the master clock is running near the seek target.
            val masterPlaying = if (separateAudio) audioPlayerState.isPlaying else playerState.isPlaying
            // Any backward candidate while the master is not running is
            // stale-position artifact (e.g. exactly the next clip's start,
            // which would flip primary back to the previous clip at its
            // inclusive end and oscillate across the boundary).
            if (!effectiveWallClock && !masterPlaying && externalMs == lastEmittedMs &&
                (kotlin.math.abs(newPlayhead - lastEmittedMs) > 250L || newPlayhead < lastEmittedMs)
            ) {
                newPlayhead = lastEmittedMs
                if (separateAudio && ac != null && ticks % 15 == 0 && !audioPlayerState.isLoading) {
                    val acSpeed2 = ac.speed.takeIf { it > 0.01f } ?: 1f
                    val expectedAudioSourceMs = ac.sourceStartMs +
                        ((lastEmittedMs - ac.startMs) * acSpeed2).toLong()
                    seekToPosition(audioPlayerState, expectedAudioSourceMs, audioFileDurationMs, 999f, 0)
                    audioPlayerState.play()
                }
            }
            if (ticks > 5 && externalMs != lastEmittedMs && kotlin.math.abs(externalMs - newPlayhead) > 250L) {
                // Scrubbed externally during playback: re-anchor the loop
                // and seek the players to the new position instead of
                // fighting the drag on the next tick.
                newPlayhead = externalMs
                wallAnchorMs = externalMs
                wallMark = TimeSource.Monotonic.markNow()
                if (hasTimedSurface) {
                    val srcOffset = externalMs - primaryVideo.startMs
                    seekToPosition(
                        playerState,
                        primaryVideo.sourceStartMs + (srcOffset * primaryVideo.speed).toLong(),
                        fullFileDurationMs,
                        999f,
                        0,
                    )
                }
                if (!singlePlayerAudio && audioSourcePath != null && canPlayAudio && audioStartMs != null &&
                    audioEndMs != null && audioPlayerReady && audioFileDurationMs > 0L
                ) {
                    if (externalMs in audioStartMs until audioEndMs) {
                        val audioOffset = externalMs - audioStartMs
                        seekToPosition(
                            audioPlayerState,
                            audioSourceStartMs + (audioOffset * audioSpeed).toLong(),
                            audioFileDurationMs,
                            999f,
                            0,
                        )
                    } else {
                        audioPlayerState.pause()
                    }
                }
            }

            // End-of-clip handling comes before any play re-assert:
            // kdroidfilter's play() at ENDED seeks to 0 and plays, and its
            // currentTime can also reset to 0 there, both of which would
            // loop playback back to the start instead of stopping.
            val masterResetToStart = !effectiveWallClock && ticks > 5 && externalMs == lastEmittedMs &&
                lastEmittedMs > clipEndMs - 1000L &&
                if (separateAudio && ac != null) {
                    masterSourceMs < ac.sourceStartMs
                } else {
                    masterSourceMs < primaryVideo.sourceStartMs
                }
            val masterEndedNearEnd = !effectiveWallClock && ticks > 5 && externalMs == lastEmittedMs &&
                newPlayhead >= clipEndMs - 250L &&
                !(if (separateAudio) audioPlayerState.isPlaying else playerState.isPlaying) &&
                !(if (separateAudio) audioPlayerState.isLoading else playerState.isLoading)
            // Audio master dropped play just before its clip's end (the
            // re-assert below is guarded away there): stepping the
            // playhead onto the clip end lets composition switch to the
            // next audio clip and this effect relaunch onto it, instead
            // of freezing forever 90ms short of the boundary.
            val acEndMs = ac?.let { it.startMs + it.durationMs }
            val audioClipEnded = separateAudio && acEndMs != null && ticks > 5 &&
                externalMs == lastEmittedMs && !audioPlayerState.isPlaying &&
                !audioPlayerState.isLoading &&
                newPlayhead >= acEndMs - 250L && newPlayhead < acEndMs
            if (masterResetToStart || masterEndedNearEnd) {
                newPlayhead = clipEndMs
            } else if (audioClipEnded) {
                newPlayhead = acEndMs!!
            }

            // The seek-then-play at loop entry can be dropped by the player
            // during prepare (play intent lost, clock frozen at the seek
            // point); re-assert periodically while VM wants playback.
            if (newPlayhead < clipEndMs - 300L && ticks % 15 == 0 && !playerState.isPlaying) {
                if (hasTimedSurface) {
                    playerState.play()
                } else if (primaryIsStill) {
                    stillPlayRequested = false
                    playStillForDisplay()
                }
            }
            if (separateAudio && ac != null && ticks % 15 == 0 &&
                !audioPlayerState.isPlaying && !audioPlayerState.isLoading &&
                newPlayhead in ac.startMs until (ac.startMs + ac.durationMs - 300L)
            ) {
                audioPlayerState.play()
            }
            if (separateAudio && ac != null && ticks % 15 == 0 &&
                !audioPlayerState.isPlaying && !audioPlayerState.isLoading &&
                newPlayhead in ac.startMs until (ac.startMs + ac.durationMs - 300L)
            ) {
                audioPlayerState.play()
            }

            // Video follows the audio master: correct only the video
            // player (a visual seek is inaudible; reseeking audio clicks).
            if (separateAudio && hasTimedSurface && !playerState.isLoading && ticks > 2 &&
                newPlayhead in primaryVideo.startMs until clipEndMs
            ) {
                val expectedVideoSourceMs = primaryVideo.sourceStartMs +
                    ((newPlayhead - primaryVideo.startMs) * safeSpeed).toLong()
                val videoPosMs = (playerState.currentTime * 1000.0).toLong()
                if (kotlin.math.abs(videoPosMs - expectedVideoSourceMs) > 250L &&
                    fullFileDurationMs > 0L
                ) {
                    val target = (expectedVideoSourceMs.toFloat() / fullFileDurationMs * 999f)
                        .coerceIn(0f, 999f)
                    playerState.sliderPos = target
                    playerState.seekTo(target)
                }
            }

            if (newPlayhead >= clipEndMs) {
                val timelineEndMs = snapshot?.timeline?.tracks
                    ?.flatMap { it.clips }
                    ?.maxOfOrNull { it.timelineStartUs + it.timelineDurationUs }
                    ?.div(1000L) ?: clipEndMs
                if (clipEndMs < timelineEndMs) {
                    // Primary clip ended but the timeline continues (next
                    // clip takes over): step 1ms past the boundary so
                    // composition switches the primary clip and this effect
                    // relaunches onto it, still playing, instead of parking
                    // paused at the boundary forever (Play at exactly the
                    // old clip end would immediately re-break the same way).
                    playbackEmit(clipEndMs + 1L)
                } else {
                    playbackEmit(clipEndMs)
                    onPlayingChange(false)
                    playerState.pause()
                    audioPlayerState.pause()
                }
                break
            }

            lastEmittedMs = newPlayhead
            playbackEmit(newPlayhead)

            if (audioEndMs != null && newPlayhead >= audioEndMs) {
                audioPlayerState.pause()
            }
        }
    }

    // Paused scrubbing: seek the surface player to the playhead so the
    // preview shows the frame under the playhead (the composite route
    // already re-renders per playhead change; the surface route otherwise
    // stays frozen on the last played frame). Relaunching per tick
    // coalesces fast drags: only the final position completes its seek.
    LaunchedEffect(playheadMs, isPlaying, primaryVideo?.id, playerReady, fullFileDurationMs, canPlayPrimary) {
        if (isPlaying) return@LaunchedEffect
        val video = primaryVideo ?: return@LaunchedEffect
        if (isStillImagePath(video.sourcePath)) {
            // A single play() here races the load effect's prepare and
            // can be dropped, leaving a black preview while paused;
            // retry until the surface reports playing (it then holds
            // the still frame silently).
            if (canPlayPrimary) {
                var tries = 0
                while (isActive && !playerState.isPlaying && tries < 20) {
                    stillPlayRequested = false
                    playStillForDisplay()
                    delay(250)
                    tries++
                }
            }
            return@LaunchedEffect
        }
        if (!canPlayPrimary || !playerReady || fullFileDurationMs <= 0L) return@LaunchedEffect
        val offsetInClip = (playheadMs - video.startMs).coerceIn(0L, video.durationMs)
        val sourceTimeMs = video.sourceStartMs + (offsetInClip * video.speed).toLong()
        seekToPosition(playerState, sourceTimeMs, fullFileDurationMs, 999f, 0)
    }

    val primaryLocalUs = if (primaryVideo != null) (playheadMs - primaryVideo.startMs) * 1000L else 0L
    val primaryOwnTransform = findTransformFilter(primaryVideo?.filters ?: emptyList())
    val primaryKfScale = primaryVideo?.keyframes?.evaluate(KeyframeParams.TRANSFORM_SCALE, primaryLocalUs)
    val primaryKfTx = primaryVideo?.keyframes?.evaluate(KeyframeParams.TRANSFORM_TRANSLATE_X, primaryLocalUs)
    val primaryKfTy = primaryVideo?.keyframes?.evaluate(KeyframeParams.TRANSFORM_TRANSLATE_Y, primaryLocalUs)
    val primaryKfRot = primaryVideo?.keyframes?.evaluate(KeyframeParams.TRANSFORM_ROTATE, primaryLocalUs)
    val hasPrimaryKF = primaryKfScale != null || primaryKfTx != null || primaryKfTy != null || primaryKfRot != null

    val currentEffectiveScale by rememberUpdatedState(
        if (hasPrimaryKF) (primaryKfScale ?: primaryOwnTransform?.scale ?: defaultOf(KeyframeParams.TRANSFORM_SCALE)).coerceIn(0.1f, 10f)
        else primaryOwnTransform?.scale ?: defaultOf(KeyframeParams.TRANSFORM_SCALE)
    )
    val currentEffectiveTx by rememberUpdatedState(
        if (hasPrimaryKF) (primaryKfTx ?: primaryOwnTransform?.translateX ?: defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_X))
        else primaryOwnTransform?.translateX ?: defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_X)
    )
    val currentEffectiveTy by rememberUpdatedState(
        if (hasPrimaryKF) (primaryKfTy ?: primaryOwnTransform?.translateY ?: defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_Y))
        else primaryOwnTransform?.translateY ?: defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_Y)
    )
    val currentEffectiveRot by rememberUpdatedState(
        if (hasPrimaryKF) (primaryKfRot ?: primaryOwnTransform?.rotate ?: defaultOf(KeyframeParams.TRANSFORM_ROTATE))
        else primaryOwnTransform?.rotate ?: defaultOf(KeyframeParams.TRANSFORM_ROTATE)
    )

    val previewModifier = modifier
        .background(Color.Black)
        .onSizeChanged { viewportSize = it }
        .pointerInput(clipKey) {
            awaitEachGesture {
                awaitFirstDown(requireUnconsumed = false)
                if (isPlaying) return@awaitEachGesture

                var initialRs = renderScale
                var initialRtx = renderTranslateX
                var initialRty = renderTranslateY
                var initialRrot = renderRotate

                if (transformFilter != null && !isInteracting) {
                    isInteracting = true
                    initialRs = renderScale
                    initialRtx = renderTranslateX
                    initialRty = renderTranslateY
                    initialRrot = renderRotate
                    onDragStart?.invoke()
                }

                do {
                    val event = awaitPointerEvent()
                    val zoom = event.calculateZoom()
                    val pan = event.calculatePan()
                    val rotation = event.calculateRotation()

                    if (zoom != 1f || pan != Offset.Zero || rotation != 0f) {
                        if (overlayDragActive) {
                            // A text overlay owns this gesture; otherwise the
                            // view zoom would pan underneath the dragged text.
                        } else if (transformFilter != null) {
                            renderScale = (renderScale * zoom).coerceIn(0.1f, 10f)
                            renderRotate += rotation
                            val normPanX = pan.x / maxOf(viewportSize.width, 1)
                            val normPanY = pan.y / maxOf(viewportSize.height, 1)
                            renderTranslateX += normPanX
                            renderTranslateY += normPanY
                            onTransformChanged?.invoke(renderScale, renderTranslateX, renderTranslateY, renderRotate)
                        } else {
                            visualScale = (visualScale * zoom).coerceIn(0.5f, 5f)
                            visualTranslateX += pan.x
                            visualTranslateY += pan.y
                        }
                    }
                } while (event.changes.any { it.pressed })

                if (transformFilter != null) {
                    isInteracting = false
                    if (currentAutoKeyframeEnabled && selectedClipId != null) {
                        val scaleDelta = if (initialRs != 0f) renderScale / initialRs else renderScale
                        val txDelta = renderTranslateX - initialRtx
                        val tyDelta = renderTranslateY - initialRty
                        val rotDelta = renderRotate - initialRrot
                        currentOnSetKeyframe?.invoke(
                            selectedClipId, currentPlayheadMs,
                            currentEffectiveScale * scaleDelta,
                            currentEffectiveTx + txDelta,
                            currentEffectiveTy + tyDelta,
                            currentEffectiveRot + rotDelta,
                        )
                    } else {
                        onCommitTransform?.invoke()
                    }
                }
            }
        }
        .pointerInput(clipKey) {
            detectTapGestures(
                onDoubleTap = {
                    if (isPlaying) return@detectTapGestures
                    if (transformFilter != null) {
                        renderScale = 1f
                        renderTranslateX = defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_X)
                        renderTranslateY = defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_Y)
                        renderRotate = defaultOf(KeyframeParams.TRANSFORM_ROTATE)
                        onTransformChanged?.invoke(defaultOf(KeyframeParams.TRANSFORM_SCALE), defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_X), defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_Y), defaultOf(KeyframeParams.TRANSFORM_ROTATE))
                        if (currentAutoKeyframeEnabled && selectedClipId != null) {
                            currentOnSetKeyframe?.invoke(selectedClipId, currentPlayheadMs, defaultOf(KeyframeParams.TRANSFORM_SCALE), defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_X), defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_Y), defaultOf(KeyframeParams.TRANSFORM_ROTATE))
                        } else {
                            onCommitTransform?.invoke()
                        }
                    } else {
                        visualScale = defaultOf(KeyframeParams.TRANSFORM_SCALE)
                        visualTranslateX = defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_X)
                        visualTranslateY = defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_Y)
                        syncVisualTransform()
                    }
                }
            )
        }

    fun clipDisplayValues(
        clip: VisibleMedia.Video?,
        kfScale: Float?,
        kfTx: Float?,
        kfTy: Float?,
        kfRot: Float?,
        hasKF: Boolean,
        staticFilter: RustTransformFilterSnapshot?,
    ): TransformValues {
        val scale = if (hasKF) (kfScale ?: staticFilter?.scale ?: defaultOf(KeyframeParams.TRANSFORM_SCALE)).coerceIn(0.1f, 10f)
            else staticFilter?.scale ?: defaultOf(KeyframeParams.TRANSFORM_SCALE)
        val tx = if (hasKF) (kfTx ?: staticFilter?.translateX ?: defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_X))
            else staticFilter?.translateX ?: defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_X)
        val ty = if (hasKF) (kfTy ?: staticFilter?.translateY ?: defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_Y))
            else staticFilter?.translateY ?: defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_Y)
        val rot = if (hasKF) (kfRot ?: staticFilter?.rotate ?: defaultOf(KeyframeParams.TRANSFORM_ROTATE))
            else staticFilter?.rotate ?: defaultOf(KeyframeParams.TRANSFORM_ROTATE)
        return TransformValues(scale = scale, scaleY = staticFilter?.scaleY ?: scale, tx = tx, ty = ty, rot = rot)
    }

    val primaryDisplay = if (isInteracting && transformFilter != null) {
        TransformValues(
            scale = renderScale,
            scaleY = transformFilter?.scaleY ?: renderScale,
            tx = renderTranslateX,
            ty = renderTranslateY,
            rot = renderRotate,
        )
    } else {
        clipDisplayValues(primaryVideo, primaryKfScale, primaryKfTx, primaryKfTy, primaryKfRot, hasPrimaryKF, primaryOwnTransform)
    }

    val sourceWidth = snapshot?.timeline?.tracks
        ?.flatMap { it.clips }
        ?.firstNotNullOfOrNull { clip ->
            (clip.kind as? RustVideoClipKind)?.width?.takeIf { it > 0 }
        } ?: 0
    val sourceHeight = snapshot?.timeline?.tracks
        ?.flatMap { it.clips }
        ?.firstNotNullOfOrNull { clip ->
            (clip.kind as? RustVideoClipKind)?.height?.takeIf { it > 0 }
        } ?: 0
    val (exportWidth, exportHeight) = snapshot?.exportProfile?.resolution
        ?.pixelSize(sourceWidth, sourceHeight) ?: (0 to 0)

    val contentArea = remember(viewportSize, exportWidth, exportHeight) {
        val vw = viewportSize.width.coerceAtLeast(1).toFloat()
        val vh = viewportSize.height.coerceAtLeast(1).toFloat()
        if (exportWidth <= 0 || exportHeight <= 0) {
            Rect(0f, 0f, vw, vh)
        } else {
            val exportAspect = exportWidth.toFloat() / exportHeight.toFloat()
            val viewAspect = vw / vh
            val (fw, fh) = if (exportAspect > viewAspect) {
                vw to vw / exportAspect
            } else {
                vh * exportAspect to vh
            }
            Rect((vw - fw) / 2f, (vh - fh) / 2f, (vw + fw) / 2f, (vh + fh) / 2f)
        }
    }

    val fullRenderWidth = if (exportWidth > 0) exportWidth else contentArea.width.toInt().coerceAtLeast(1)
    val fullRenderHeight = if (exportHeight > 0) exportHeight else contentArea.height.toInt().coerceAtLeast(1)
    val renderTimestampUs = playheadMs * 1000L
    // Overlay glyph sizes are project pixels; scale them to the content box so a
    // title on a 4K project is the same size on a phone preview.
    val overlayScale = overlayScaleFor(exportHeight, contentArea.height)
    val subtitleOverlays = visibleMedia.filterIsInstance<VisibleMedia.Subtitle>()

    val scene by store.scene.collectAsState()
    val previewCanvas = PixelSize(fullRenderWidth, fullRenderHeight)
    val previewViewport = PixelSize(
        viewportSize.width.coerceAtLeast(1),
        viewportSize.height.coerceAtLeast(1),
    )
    // The buffer is never bigger than the surface it is drawn into, and a paused
    // frame supersamples it so the platform scales down rather than up.
    val previewSize = if (isPlaying) {
        choosePreviewSize(
            canvas = previewCanvas,
            viewport = previewViewport,
            maxLongEdgePx = PLAYBACK_MAX_LONG_EDGE,
            maxPixels = PLAYBACK_MAX_PIXELS,
        )
    } else {
        choosePreviewSize(
            canvas = previewCanvas,
            viewport = previewViewport,
            maxLongEdgePx = PAUSED_MAX_LONG_EDGE,
            maxPixels = PAUSED_MAX_PIXELS,
            supersample = PREVIEW_SUPERSAMPLE,
        )
    }

    val composited by previewQueue.frame.collectAsState()
    val previewError by previewQueue.error.collectAsState()
    LaunchedEffect(previewError) {
        previewFailure = previewError?.let { "Preview render failed: ${it.message ?: it::class.simpleName}" }
    }
    LaunchedEffect(composited) {
        val frame = composited ?: return@LaunchedEffect
        compositeFrame = frame.image
        compositePlayheadUs = frame.timeUs
    }

    // The epoch marks what invalidates a displayed frame: the scene, the
    // viewport, the playback route, the chain inputs. It must NOT follow the
    // playhead, or every tick would drop the frame still being rendered and
    // playback would fall behind and stall.
    val epochCounter = remember { longArrayOf(0L) }
    val presentationEpoch = remember(
        scene,
        previewSize,
        visibleMedia,
        isPlaying,
        cropEditing,
        selectedClipId,
        settings.hardwareAccelerationEnabled,
    ) {
        epochCounter[0] += 1L
        epochCounter[0]
    }

    LaunchedEffect(
        scene,
        previewSize,
        presentationEpoch,
        renderTimestampUs,
        visibleMedia,
        isPlaying,
        cropEditing,
        selectedClipId,
        settings.hardwareAccelerationEnabled,
        wantsComposite,
    ) {
        if (scene == null || visibleMedia.isEmpty() || !wantsComposite) {
            compositeFrame = null
            compositePlayheadUs = Long.MIN_VALUE
            previewQueue.invalidate()
            return@LaunchedEffect
        }
        val currentScene = scene ?: return@LaunchedEffect
        val dueUs = if (isPlaying) {
            (renderTimestampUs / previewFrameStepUs) * previewFrameStepUs
        } else {
            renderTimestampUs
        }
        previewQueue.submit(
            CompositeRequest(
                scene = currentScene,
                presentationEpoch = presentationEpoch,
                timeUs = dueUs,
                size = previewSize,
                playing = isPlaying,
                hardwareAcceleration = settings.hardwareAccelerationEnabled,
                ignoreCropClipId = if (cropEditing) selectedClipId else null,
            )
        )
        if (isPlaying) {
            val fps = snapshot?.exportProfile?.fps?.takeIf { it > 0.0 } ?: 30.0
            val framesPerJob = previewQueue.renderCostSeconds.value * fps
            val load = framesPerJob * 1.15
            val lead = if (load <= 1.0) 1L else ceil(framesPerJob).toLong()
            val stride = if (load <= 1.0) 1L else ceil(load).toLong()
            prefetchLead = lead
            prefetchStride = stride
            val timelineEndUs = snapshot?.timeline?.tracks
                ?.flatMap { it.clips }
                ?.maxOfOrNull { it.timelineStartUs + it.timelineDurationUs } ?: dueUs
            val horizonUs = dueUs + 1_000_000L
            val prefetch = (0 until 14).mapNotNull { i ->
                val t = dueUs + (lead + i * stride) * previewFrameStepUs
                if (t > timelineEndUs || t > horizonUs) {
                    null
                } else {
                    CompositeRequest(
                        scene = currentScene,
                        presentationEpoch = presentationEpoch,
                        timeUs = t,
                        size = previewSize,
                        playing = true,
                        hardwareAcceleration = settings.hardwareAccelerationEnabled,
                        ignoreCropClipId = if (cropEditing) selectedClipId else null,
                    )
                }
            }
            previewQueue.submitPrefetch(prefetch)
        }
    }

    val compositeBitmap = remember(compositeFrame) { compositeFrame?.toImageBitmap() }
    // Hold the last composite frame while it is the intended display:
    // hiding it whenever a render lagged the playhead let the raw surface
    // underneath show through at the wrong aspect and sharpness, so the
    // picture flickered in size every time freshness toggled. The one
    // exception is a long render stall (>1s behind the playhead) on a
    // scene the surface represents identically (same canvas rect and
    // transforms): there the moving surface beats a frozen held frame,
    // and normal render cadence never reaches the threshold.
    val compositeIsFresh = compositeBitmap != null &&
        (!isPlaying || !surfaceCanRepresentScene ||
            renderTimestampUs - compositePlayheadUs <= PLAYBACK_STALE_FALLBACK_US)
    // Who draws the overlay words follows whichever display is on
    // screen: while a composited frame shows, Rust draws them;
    // otherwise this panel does, from shaped outlines.
    val wordsDrawnByComposite = wantsComposite && compositeBitmap != null && compositeIsFresh
    val thumbnailBitmap = remember(thumbnailFallback) { thumbnailFallback?.toImageBitmap() }

    val transformModifier = Modifier
        .fillMaxSize()
        .graphicsLayer {
            scaleX = visualScale
            scaleY = visualScale
            translationX = visualTranslateX
            translationY = visualTranslateY
            rotationZ = 0f
        }

    Box(
        modifier = previewModifier.clipToBounds(),
        contentAlignment = Alignment.Center,
    ) {
        when {
            visibleMedia.isEmpty() && thumbnailFallback == null -> {
                Column(
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.Center,
                ) {
                    Icon(
                        Icons.Default.VideoFile, null,
                        modifier = Modifier.size(48.dp),
                        tint = Color.White.copy(alpha = 0.3f),
                    )
                    Spacer(Modifier.height(8.dp))
                    Text(
                        "No content at playhead",
                        style = MaterialTheme.typography.bodySmall,
                        color = Color.White.copy(alpha = 0.4f),
                    )
                }
            }

            else -> {
                Box(modifier = Modifier.fillMaxSize()) {
                    Box(modifier = transformModifier) {
                        Box(
                            modifier = Modifier
                                .fillMaxSize()
                                .background(Color.Black),
                        )

                        if (!hasVideoLayer) {
                            thumbnailBitmap?.let { thumbnail ->
                                Image(
                                    bitmap = thumbnail,
                                    contentDescription = "Thumbnail",
                                    modifier = Modifier.fillMaxSize(),
                                    contentScale = ContentScale.Fit,
                                )
                            }
                        }

                        if (surfaceReady) {
                            // The surface renders into the same canvas rect
                            // the composite targets (contentArea), not the
                            // whole panel box: filling the box made its
                            // letterboxing and transform shifts disagree
                            // with the composite geometry, so the picture
                            // jumped size whenever the surface showed
                            // through (native route, or before the first
                            // composite frame of a segment lands).
                            val canvasDensity = LocalDensity.current
                            Box(
                                modifier = Modifier
                                    .align(Alignment.Center)
                                    .size(
                                        width = with(canvasDensity) { contentArea.width.toDp() },
                                        height = with(canvasDensity) { contentArea.height.toDp() },
                                    )
                                    .clipToBounds(),
                            ) {
                                // The surface view sizes itself once from
                                // the constraints at creation; during
                                // initial layout those are transient (the
                                // panel height settles later), which left
                                // it measuring short - a squashed strip at
                                // the top of the box - until recreated.
                                key(viewportSize) {
                                    VideoPlayerSurface(
                                        playerState = playerState,
                                        modifier = Modifier
                                            .fillMaxSize()
                                            .then(
                                                clipTransformModifier(
                                                    primaryDisplay,
                                                    IntSize(
                                                        contentArea.width.toInt().coerceAtLeast(1),
                                                        contentArea.height.toInt().coerceAtLeast(1),
                                                    ),
                                                ),
                                            )
                                            .then(surfaceEffectsModifier(primaryVideo?.filters.orEmpty(), primaryVideo?.opacity ?: 1f)),
                                    )
                                }
                            }
                        }

                        previewFailure?.let { failure ->
                            Text(
                                failure,
                                style = MaterialTheme.typography.labelSmall,
                                color = Color(0xFFFFB4A4),
                                modifier = Modifier
                                    .align(Alignment.BottomCenter)
                                    .background(Color(0xCC1A1A1A))
                                    .padding(horizontal = 8.dp, vertical = 4.dp),
                            )
                        }

                        if (wantsComposite && compositeBitmap != null && compositeIsFresh) {
                            Image(
                                bitmap = compositeBitmap,
                                contentDescription = "Preview",
                                modifier = Modifier.fillMaxSize(),
                                contentScale = ContentScale.Fit,
                            )
                        } else if (!surfaceReady && thumbnailBitmap == null && visibleMedia.isNotEmpty()) {
                            Icon(
                                Icons.Default.VideoFile, null,
                                modifier = Modifier.size(48.dp),
                                tint = Color.White.copy(alpha = 0.3f),
                            )
                        }

                        textOverlays.forEach { textOverlay ->
                        val style = textOverlay.style
                        // Read at gesture start, not at modifier creation: the
                        // pointerInput key does not change when the panel or a
                        // drag edits the style.
                        val latestTextPos by rememberUpdatedState(
                            textOverlay.style.positionX to textOverlay.style.positionY
                        )
                        val latestTextSize by rememberUpdatedState(textOverlay.style.fontSize)
                        var overlayBox by remember(textOverlay.id, textOverlay.text, style) {
                            mutableStateOf(IntSize.Zero)
                        }
                        val textSelected = textOverlay.id == selectedClipId && !isPlaying

                        ShapedTextOverlay(
                            text = textOverlay.text,
                            style = style,
                            scalePx = overlayScale,
                            session = previewSession,
                            selected = textSelected,
                            // While the Rust composite owns the route it draws the
                            // words itself: keep this box as the drag target only.
                            interactionOnly = wordsDrawnByComposite,
                            modifier = Modifier
                                .wrapContentSize(Alignment.TopStart)
                                .onSizeChanged { overlayBox = it }
                                .offset {
                                    val anchor = overlayAnchorOffset(
                                        normalizedX = style.positionX,
                                        normalizedY = style.positionY,
                                        contentArea = contentArea,
                                        contentWidth = contentArea.width,
                                        contentHeight = contentArea.height,
                                        boxWidth = overlayBox.width.toFloat(),
                                        boxHeight = overlayBox.height.toFloat(),
                                        alignment = style.alignment,
                                    )
                                    IntOffset(anchor.x.toInt(), anchor.y.toInt())
                                }
                                // Pad widens the hit area beyond the glyphs: at
                                // default font sizes the text box alone is a few
                                // pixels and taps land on the preview pan instead.
                                .padding(12.dp)
                                .pointerInput(textOverlay.id, isPlaying, contentArea) {
                                    if (isPlaying) return@pointerInput
                                    awaitEachGesture {
                                        awaitFirstDown(requireUnconsumed = false)
                                        val startPos = latestTextPos
                                        val startSize = latestTextSize
                                        overlayDragActive = true
                                        onTextDragStart?.invoke()
                                        var moved = false
                                        // Accumulate from the gesture start: the style
                                        // snapshot updates live under the finger, so
                                        // reading it back mid-gesture would compound.
                                        var px = startPos.first
                                        var py = startPos.second
                                        var fs = startSize
                                        do {
                                            val event = awaitPointerEvent()
                                            val zoom = event.calculateZoom()
                                            val pan = event.calculatePan()
                                            if (zoom == 1f && pan == Offset.Zero) continue
                                            moved = true
                                            event.changes.forEach { it.consume() }
                                            // Both the offset above and this delta live in the
                                            // same (possibly view-zoomed) space, so the ratio
                                            // keeps the text glued under the finger.
                                            val cw = contentArea.width.coerceAtLeast(1f)
                                            val ch = contentArea.height.coerceAtLeast(1f)
                                            if (pan != Offset.Zero) {
                                                px = (px + pan.x / cw).coerceIn(0f, 1f)
                                                py = (py + pan.y / ch).coerceIn(0f, 1f)
                                                onTextPositionChanged?.invoke(textOverlay.id, px, py)
                                            }
                                            if (zoom != 1f) {
                                                fs = (fs * zoom).coerceIn(12f, 120f)
                                                onTextFontSizeChanged?.invoke(textOverlay.id, fs)
                                            }
                                        } while (event.changes.any { it.pressed })
                                        overlayDragActive = false
                                        onTextDragEnd?.invoke()
                                        // Release without moving = tap/long-press:
                                        // select the clip (the caller opens its
                                        // properties), so editing a title does not
                                        // start with hunting for the button.
                                        if (!moved) onTextClipSelected?.invoke(textOverlay.id)
                                    }
                                },
                        )
                    }
                    }

                    subtitleOverlays.forEach { subtitle ->
                        var subtitleBox by remember(subtitle.id, subtitle.text) {
                            mutableStateOf(IntSize.Zero)
                        }
                        ShapedSubtitleOverlay(
                            text = subtitle.text,
                            scalePx = overlayScale,
                            session = previewSession,
                            interactionOnly = wordsDrawnByComposite,
                            modifier = Modifier
                                .padding(12.dp)
                                .pointerInput(subtitle.id, isPlaying) {
                                    if (isPlaying) return@pointerInput
                                    detectTapGestures(
                                        onTap = { onTextClipSelected?.invoke(subtitle.id) },
                                        onLongPress = { onTextClipSelected?.invoke(subtitle.id) },
                                    )
                                }
                                .onSizeChanged { subtitleBox = it }
                                .offset {
                                    val anchor = subtitleAnchorOffset(
                                        contentArea = contentArea,
                                        contentWidth = contentArea.width,
                                        contentHeight = contentArea.height,
                                        boxWidth = subtitleBox.width.toFloat(),
                                        boxHeight = subtitleBox.height.toFloat(),
                                    )
                                    IntOffset(anchor.x.toInt(), anchor.y.toInt())
                                },
                        )
                    }

                    if (canEditCrop && cropEditing) {
                        CropOverlay(
                            contentArea = contentArea,
                            crop = selectedCropFilter,
                            clipId = selectedClipId,
                            isPlaying = isPlaying,
                            onChanged = onCropChanged,
                            onDragStart = onCropDragStart,
                            onDragEnd = onCropDragEnd,
                        )
                    }

                    if (canEditMasks && maskEditing) {
                        MaskOverlay(
                            contentArea = contentArea,
                            renderWidth = fullRenderWidth.toFloat(),
                            renderHeight = fullRenderHeight.toFloat(),
                            masks = shapeMasks,
                            clipId = selectedClipId,
                            keyframes = selectedClip?.keyframes ?: RustKeyframeCurve(),
                            localUs = renderTimestampUs - (selectedClip?.timelineStartUs ?: 0L),
                            isPlaying = isPlaying,
                            onChanged = onMaskChanged,
                            onDragStart = onMaskDragStart,
                            onDragEnd = onMaskDragEnd,
                            onDragCancel = onMaskDragCancel,
                        )
                    }

                    if (exportWidth > 0 && exportHeight > 0) {
                        val exportFrameRect = contentArea

                        val nonExportColor = MaterialTheme.colorScheme.surfaceContainerLowest
                        val exportColor = Color.Transparent  // .copy(alpha = 0.10f)
                        val borderColor = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.25f)

                        Canvas(modifier = Modifier.fillMaxSize()) {
                            drawRect(exportColor, topLeft = Offset(exportFrameRect.left, exportFrameRect.top), size = Size(exportFrameRect.width, exportFrameRect.height))

                            drawRect(nonExportColor, topLeft = Offset(0f, 0f), size = Size(size.width, exportFrameRect.top))
                            drawRect(nonExportColor, topLeft = Offset(0f, exportFrameRect.bottom), size = Size(size.width, size.height - exportFrameRect.bottom))
                            drawRect(nonExportColor, topLeft = Offset(0f, exportFrameRect.top), size = Size(exportFrameRect.left, exportFrameRect.height))
                            drawRect(nonExportColor, topLeft = Offset(exportFrameRect.right, exportFrameRect.top), size = Size(size.width - exportFrameRect.right, exportFrameRect.height))

                            drawRect(
                                borderColor,
                                topLeft = Offset(exportFrameRect.left, exportFrameRect.top),
                                size = Size(exportFrameRect.width, exportFrameRect.height),
                                style = Stroke(width = 2.dp.toPx()),
                            )
                        }
                    }
                    if (canEditCrop) {
                        FilterChip(
                            selected = cropEditing,
                            onClick = {
                                cropEditing = !cropEditing
                                if (cropEditing) maskEditing = false
                            },
                            label = { Text("Crop", style = MaterialTheme.typography.labelSmall) },
                            modifier = Modifier.align(Alignment.TopStart).padding(8.dp),
                        )
                    }
                    if (canEditMasks) {
                        FilterChip(
                            selected = maskEditing,
                            onClick = {
                                maskEditing = !maskEditing
                                if (maskEditing) cropEditing = false
                            },
                            label = { Text("Masks", style = MaterialTheme.typography.labelSmall) },
                            modifier = Modifier.align(Alignment.TopStart).padding(start = if (canEditCrop) 92.dp else 8.dp, top = 8.dp),
                        )
                    }
                    if (zoomed) {
                        TextButton(
                            onClick = {
                                visualScale = defaultOf(KeyframeParams.TRANSFORM_SCALE)
                                visualTranslateX = defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_X)
                                visualTranslateY = defaultOf(KeyframeParams.TRANSFORM_TRANSLATE_Y)
                            },
                            modifier = Modifier.align(Alignment.TopEnd).padding(8.dp),
                            contentPadding = PaddingValues(horizontal = 10.dp, vertical = 4.dp),
                        ) {
                            Text("Reset zoom", style = MaterialTheme.typography.labelSmall)
                        }
                    }
                }
            }
        }
    }
}

private const val PLAYBACK_MAX_LONG_EDGE = 1280
private const val PLAYBACK_MAX_PIXELS = 1_048_576
private const val PLAYBACK_STALE_FALLBACK_US = 1_000_000L
private const val PAUSED_MAX_LONG_EDGE = 2560
private val PAUSED_MAX_PIXELS = MAX_PREVIEW_PIXELS.toInt()
private const val PREVIEW_SUPERSAMPLE = 2

private data class AudioClipInfo(
    val id: String,
    val startMs: Long,
    val durationMs: Long,
    val sourceStartMs: Long,
    val speed: Float,
)

private enum class CropGrab {
    None,
    Move,
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

private data class CropInsets(
    val left: Float,
    val top: Float,
    val right: Float,
    val bottom: Float,
)

/// Crop box with four corner dots, four edge bars and a dimmed surround.
/// Dragging a dot or bar reshapes the box, dragging inside it moves the whole
/// box, and a double tap resets it to the full frame.
@Composable
private fun CropOverlay(
    contentArea: Rect,
    crop: RustCropFilterSnapshot,
    clipId: String,
    isPlaying: Boolean,
    onChanged: ((clipId: String, left: Float, top: Float, right: Float, bottom: Float) -> Unit)?,
    onDragStart: (() -> Unit)?,
    onDragEnd: (() -> Unit)?,
) {
    val density = LocalDensity.current
    val dotRadius = with(density) { 7.dp.toPx() }
    val grabRadius = with(density) { 28.dp.toPx() }
    val lineWidth = with(density) { 2.dp.toPx() }
    val currentInsets by rememberUpdatedState(
        CropInsets(crop.left, crop.top, crop.right, crop.bottom)
    )
    val scrim = Color.Black.copy(alpha = 0.55f)
    val outline = Color.White.copy(alpha = 0.9f)

    fun boxOf(insets: CropInsets): Rect {
        val l = contentArea.left + insets.left.coerceIn(0f, 1f) * contentArea.width
        val t = contentArea.top + insets.top.coerceIn(0f, 1f) * contentArea.height
        val r = contentArea.left + (1f - insets.right.coerceIn(0f, 1f)) * contentArea.width
        val b = contentArea.top + (1f - insets.bottom.coerceIn(0f, 1f)) * contentArea.height
        return Rect(l, t, maxOf(r, l + 1f), maxOf(b, t + 1f))
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .pointerInput(clipId, contentArea, isPlaying) {
                if (isPlaying) return@pointerInput
                val width = contentArea.width.coerceAtLeast(1f)
                val height = contentArea.height.coerceAtLeast(1f)

                fun grabAt(pos: Offset, box: Rect): CropGrab {
                    fun near(p: Offset, x: Float, y: Float) =
                        kotlin.math.abs(p.x - x) <= grabRadius &&
                            kotlin.math.abs(p.y - y) <= grabRadius
                    if (near(pos, box.left, box.top)) return CropGrab.TopLeft
                    if (near(pos, box.right, box.top)) return CropGrab.TopRight
                    if (near(pos, box.left, box.bottom)) return CropGrab.BottomLeft
                    if (near(pos, box.right, box.bottom)) return CropGrab.BottomRight
                    val withinY = pos.y > box.top - grabRadius && pos.y < box.bottom + grabRadius
                    val withinX = pos.x > box.left - grabRadius && pos.x < box.right + grabRadius
                    if (withinY && kotlin.math.abs(pos.x - box.left) <= grabRadius) return CropGrab.Left
                    if (withinY && kotlin.math.abs(pos.x - box.right) <= grabRadius) return CropGrab.Right
                    if (withinX && kotlin.math.abs(pos.y - box.top) <= grabRadius) return CropGrab.Top
                    if (withinX && kotlin.math.abs(pos.y - box.bottom) <= grabRadius) return CropGrab.Bottom
                    if (pos.x > box.left && pos.x < box.right && pos.y > box.top && pos.y < box.bottom) {
                        return CropGrab.Move
                    }
                    return CropGrab.None
                }

                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    val grab = grabAt(down.position, boxOf(currentInsets))
                    if (grab == CropGrab.None) return@awaitEachGesture

                    val start = currentInsets
                    var insets = start
                    var moveDx = 0f
                    var moveDy = 0f
                    var began = false
                    val minSpan = 0.05f

                    do {
                        val event = awaitPointerEvent()
                        val change = event.changes.firstOrNull { it.id == down.id }
                            ?: event.changes.firstOrNull()
                            ?: break
                        if (!change.pressed) break

                        // Read the delta before consuming: `positionChange()`
                        // reports zero once the change is consumed.
                        val delta = change.positionChange()
                        if (!began) {
                            began = true
                            onDragStart?.invoke()
                        }
                        change.consume()

                        // Edge drags follow the finger; a move keeps the size.
                        val nx = ((change.position.x - contentArea.left) / width).coerceIn(0f, 1f)
                        val ny = ((change.position.y - contentArea.top) / height).coerceIn(0f, 1f)
                        insets = when (grab) {
                            CropGrab.Move -> {
                                moveDx += delta.x / width
                                moveDy += delta.y / height
                                val dx = moveDx.coerceIn(-start.left, start.right)
                                val dy = moveDy.coerceIn(-start.top, start.bottom)
                                CropInsets(
                                    left = start.left + dx,
                                    top = start.top + dy,
                                    right = start.right - dx,
                                    bottom = start.bottom - dy,
                                )
                            }
                            CropGrab.Left -> start.copy(left = nx.coerceAtMost(1f - start.right - minSpan))
                            CropGrab.Right -> start.copy(right = (1f - nx).coerceAtMost(1f - start.left - minSpan))
                            CropGrab.Top -> start.copy(top = ny.coerceAtMost(1f - start.bottom - minSpan))
                            CropGrab.Bottom -> start.copy(bottom = (1f - ny).coerceAtMost(1f - start.top - minSpan))
                            CropGrab.TopLeft -> start.copy(
                                left = nx.coerceAtMost(1f - start.right - minSpan),
                                top = ny.coerceAtMost(1f - start.bottom - minSpan),
                            )
                            CropGrab.TopRight -> start.copy(
                                right = (1f - nx).coerceAtMost(1f - start.left - minSpan),
                                top = ny.coerceAtMost(1f - start.bottom - minSpan),
                            )
                            CropGrab.BottomLeft -> start.copy(
                                left = nx.coerceAtMost(1f - start.right - minSpan),
                                bottom = (1f - ny).coerceAtMost(1f - start.top - minSpan),
                            )
                            CropGrab.BottomRight -> start.copy(
                                right = (1f - nx).coerceAtMost(1f - start.left - minSpan),
                                bottom = (1f - ny).coerceAtMost(1f - start.top - minSpan),
                            )
                            CropGrab.None -> start
                        }
                        onChanged?.invoke(
                            clipId,
                            insets.left.coerceIn(0f, 1f),
                            insets.top.coerceIn(0f, 1f),
                            insets.right.coerceIn(0f, 1f),
                            insets.bottom.coerceIn(0f, 1f),
                        )
                    } while (true)

                    if (began) onDragEnd?.invoke()
                }
            }
            .pointerInput(clipId, contentArea, isPlaying) {
                if (isPlaying) return@pointerInput
                detectTapGestures(
                    onDoubleTap = {
                        onDragStart?.invoke()
                        onChanged?.invoke(clipId, 0f, 0f, 0f, 0f)
                        onDragEnd?.invoke()
                    }
                )
            }
    ) {
        val box = boxOf(crop.let { CropInsets(it.left, it.top, it.right, it.bottom) })
        Canvas(Modifier.fillMaxSize()) {
            // Dim everything outside the kept region.
            drawRect(scrim, topLeft = Offset(0f, 0f), size = Size(size.width, box.top))
            drawRect(scrim, topLeft = Offset(0f, box.bottom), size = Size(size.width, size.height - box.bottom))
            drawRect(scrim, topLeft = Offset(0f, box.top), size = Size(box.left, box.height))
            drawRect(
                scrim,
                topLeft = Offset(box.right, box.top),
                size = Size(size.width - box.right, box.height),
            )

            drawRect(
                outline,
                topLeft = Offset(box.left, box.top),
                size = Size(box.width, box.height),
                style = Stroke(width = lineWidth),
            )

            // Rule-of-thirds guides.
            val thirds = Color.White.copy(alpha = 0.35f)
            for (i in 1..2) {
                val fx = box.left + box.width * i / 3f
                val fy = box.top + box.height * i / 3f
                drawLine(thirds, Offset(fx, box.top), Offset(fx, box.bottom), lineWidth / 2f)
                drawLine(thirds, Offset(box.left, fy), Offset(box.right, fy), lineWidth / 2f)
            }

            // Edge bars.
            val bar = lineWidth * 10
            val barThick = lineWidth * 2
            val cx = box.center.x
            val cy = box.center.y
            drawLine(outline, Offset(cx - bar / 2, box.top), Offset(cx + bar / 2, box.top), barThick)
            drawLine(outline, Offset(cx - bar / 2, box.bottom), Offset(cx + bar / 2, box.bottom), barThick)
            drawLine(outline, Offset(box.left, cy - bar / 2), Offset(box.left, cy + bar / 2), barThick)
            drawLine(outline, Offset(box.right, cy - bar / 2), Offset(box.right, cy + bar / 2), barThick)

            // Corner dots.
            for (corner in listOf(
                Offset(box.left, box.top),
                Offset(box.right, box.top),
                Offset(box.left, box.bottom),
                Offset(box.right, box.bottom),
            )) {
                drawCircle(outline, radius = dotRadius, center = corner)
                drawCircle(
                    Color.Black.copy(alpha = 0.6f),
                    radius = dotRadius,
                    center = corner,
                    style = Stroke(width = lineWidth),
                )
            }
        }
    }
}

/// Mask outlines with direct manipulation: dragging inside a mask moves it,
/// a pinch scales it. The drawing mirrors the renderer (rotation happens
/// about the canvas centre), so what is dragged is what will be exported.
@Composable
private fun MaskOverlay(
    contentArea: Rect,
    renderWidth: Float,
    renderHeight: Float,
    masks: List<IndexedValue<RustMaskEffect>>,
    clipId: String,
    keyframes: RustKeyframeCurve,
    localUs: Long,
    isPlaying: Boolean,
    onChanged: ((clipId: String, index: Int, mask: RustMaskEffect) -> Boolean)?,
    onDragStart: (() -> Unit)?,
    onDragEnd: (() -> Unit)?,
    onDragCancel: (() -> Unit)?,
) {
    val density = LocalDensity.current
    val dotRadius = with(density) { 3.5.dp.toPx() }
    val vertexRadius = with(density) { 4.5.dp.toPx() }
    val handleRadius = with(density) { 4.dp.toPx() }
    val handleGrabRadius = with(density) { 18.dp.toPx() }
    val vertexGrabRadius = with(density) { 14.dp.toPx() }
    val bodyGrabRadius = with(density) { 12.dp.toPx() }
    val lineWidth = with(density) { 1.5.dp.toPx() }
    val currentMasks by rememberUpdatedState(masks)
    val currentKeyframes by rememberUpdatedState(keyframes)
    val currentLocalUs by rememberUpdatedState(localUs)
    val currentContentArea by rememberUpdatedState(contentArea)
    val currentRenderWidth by rememberUpdatedState(renderWidth)
    val currentRenderHeight by rememberUpdatedState(renderHeight)
    var selection by remember(clipId) { mutableStateOf<MaskVertexSelection?>(null) }
    val currentSelection by rememberUpdatedState(selection)
    val selectedVertex = selection
    val outline = Color(0xFF80D8FF)
    val handleColor = Color(0xFFFFD54F)

    fun geometries(): List<MaskScreenGeometry> = currentMasks.mapNotNull { (index, mask) ->
        maskScreenGeometry(
            mask,
            index,
            currentKeyframes,
            currentLocalUs,
            currentContentArea,
            currentRenderWidth,
            currentRenderHeight,
        )
    }

    fun handleHitAt(position: Offset, geoms: List<MaskScreenGeometry>): MaskHandleHit? {
        val selected = currentSelection ?: return null
        val geometry = geoms.firstOrNull { it.maskIndex == selected.maskIndex } ?: return null
        val index = selected.vertexIndex
        if (index !in geometry.vertices.indices) return null
        val inDistance = (geometry.handleIn[index] - position).getDistance()
        val outDistance = (geometry.handleOut[index] - position).getDistance()
        if (inDistance > handleGrabRadius && outDistance > handleGrabRadius) return null
        return MaskHandleHit(geometry, index, outDistance <= inDistance)
    }

    fun vertexHitAt(position: Offset, geoms: List<MaskScreenGeometry>): MaskVertexHit? {
        var best: MaskVertexHit? = null
        var bestDistance = vertexGrabRadius
        for (geometry in geoms) {
            geometry.vertices.forEachIndexed { index, point ->
                val distance = (point - position).getDistance()
                if (distance <= bestDistance) {
                    bestDistance = distance
                    best = MaskVertexHit(geometry, index)
                }
            }
        }
        return best
    }

    fun hitMaskAt(position: Offset, geoms: List<MaskScreenGeometry>): MaskScreenGeometry? =
        geoms.asReversed().firstOrNull { geometry ->
            polygonContains(geometry.outline, position) ||
                distanceToClosedPolygon(geometry.outline, position) <= bodyGrabRadius
        }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .pointerInput(clipId, contentArea, isPlaying) {
                if (isPlaying) return@pointerInput

                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    val geoms = geometries()

                    fun finishGesture(began: Boolean, failed: Boolean) {
                        if (!began) return
                        if (failed) (onDragCancel ?: onDragEnd)?.invoke() else onDragEnd?.invoke()
                    }

                    val handleHit = handleHitAt(down.position, geoms)
                    if (handleHit != null) {
                        val geometry = handleHit.geometry
                        val shape = (geometry.mask.source as? RustShapeMaskSource)?.shape as? RustPathMaskShape
                        val vertex = shape?.vertices?.getOrNull(handleHit.vertexIndex)
                        if (shape == null || vertex == null) return@awaitEachGesture
                        val startHandle = if (handleHit.out) {
                            geometry.handleOut[handleHit.vertexIndex]
                        } else {
                            geometry.handleIn[handleHit.vertexIndex]
                        }
                        val area = currentContentArea
                        var moved = Offset.Zero
                        var began = false
                        var failed = false
                        try {
                            while (true) {
                                val event = awaitPointerEvent()
                                val change = event.changes.firstOrNull { it.id == down.id }
                                    ?: event.changes.firstOrNull()
                                    ?: break
                                if (!change.pressed) break
                                val delta = change.positionChange()
                                if (delta == Offset.Zero) continue
                                if (!began) {
                                    began = true
                                    onDragStart?.invoke()
                                }
                                change.consume()
                                moved += delta
                                val alt = event.keyboardModifiers.isAltPressed
                                val target = unmapMaskPoint(startHandle + moved, geometry.transform, area)
                                val dragged = Offset(target.x - vertex.p.x, target.y - vertex.p.y)
                                val opposite = if (handleHit.out) vertex.tIn else vertex.tOut
                                val mirrored = if (alt) opposite else mirroredTangent(dragged, opposite)
                                val updated = if (handleHit.out) {
                                    vertex.copy(tOut = RustMaskPoint(dragged.x, dragged.y), tIn = mirrored)
                                } else {
                                    vertex.copy(tIn = RustMaskPoint(dragged.x, dragged.y), tOut = mirrored)
                                }
                                val vertices = shape.vertices.toMutableList()
                                vertices[handleHit.vertexIndex] = updated
                                val updatedMask = geometry.mask.copy(
                                    source = geometry.mask.source.copy(
                                        shape = shape.copy(vertices = vertices),
                                    ),
                                )
                                if (onChanged?.invoke(clipId, geometry.maskIndex, updatedMask) == false) {
                                    failed = true
                                    break
                                }
                            }
                        } finally {
                            finishGesture(began, failed)
                        }
                        return@awaitEachGesture
                    }

                    val vertexHit = vertexHitAt(down.position, geoms)
                    if (vertexHit != null) {
                        selection = MaskVertexSelection(vertexHit.geometry.maskIndex, vertexHit.vertexIndex)
                        while (true) {
                            val event = awaitPointerEvent()
                            event.changes.forEach { if (it.pressed) it.consume() }
                            if (event.changes.none { it.pressed }) break
                        }
                        return@awaitEachGesture
                    }

                    if (selection != null && hitMaskAt(down.position, geoms) == null) {
                        selection = null
                    }
                    val hit = hitMaskAt(down.position, geoms) ?: return@awaitEachGesture
                    val startMask = hit.mask
                    val stored = startMask.transform
                    val radians = (stored.rotate * PI / 180.0).toFloat()
                    val sinRotation = sin(radians)
                    val cosRotation = cos(radians)
                    var tx = stored.translateX
                    var ty = stored.translateY
                    var scale = stored.scale
                    var began = false
                    var failed = false
                    try {
                        while (true) {
                            val event = awaitPointerEvent()
                            val change = event.changes.firstOrNull { it.id == down.id }
                                ?: event.changes.firstOrNull()
                                ?: break
                            if (!change.pressed) break
                            val zoom = event.calculateZoom()
                            val pan = event.calculatePan()
                            if (zoom == 1f && pan == Offset.Zero) continue
                            if (!began) {
                                began = true
                                onDragStart?.invoke()
                            }
                            event.changes.forEach { it.consume() }
                            if (pan != Offset.Zero) {
                                val rotatedX = pan.x * cosRotation + pan.y * sinRotation
                                val rotatedY = -pan.x * sinRotation + pan.y * cosRotation
                                tx = (tx + rotatedX / currentContentArea.width.coerceAtLeast(1f)).coerceIn(-1f, 1f)
                                ty = (ty + rotatedY / currentContentArea.height.coerceAtLeast(1f)).coerceIn(-1f, 1f)
                            }
                            if (zoom != 1f) {
                                scale = (scale * zoom).coerceIn(0.05f, 10f)
                            }
                            val updated = startMask.copy(
                                transform = startMask.transform.copy(
                                    scale = scale,
                                    translateX = tx,
                                    translateY = ty,
                                ),
                            )
                            if (onChanged?.invoke(clipId, hit.maskIndex, updated) == false) {
                                failed = true
                                break
                            }
                        }
                    } finally {
                        finishGesture(began, failed)
                    }
                }
            }
    ) {
        Canvas(Modifier.fillMaxSize()) {
            for (geometry in geometries()) {
                if (geometry.outline.size >= 2) {
                    val path = Path()
                    path.moveTo(geometry.outline[0].x, geometry.outline[0].y)
                    for (index in 1 until geometry.outline.size) {
                        val point = geometry.outline[index]
                        path.lineTo(point.x, point.y)
                    }
                    path.close()
                    drawPath(path, outline, style = Stroke(width = lineWidth))
                }
                val centre = geometry.outline.fold(Offset.Zero) { sum, point -> sum + point } /
                    geometry.outline.size.coerceAtLeast(1).toFloat()
                drawCircle(outline.copy(alpha = 0.7f), radius = dotRadius, center = centre)
                val vertex = selectedVertex?.takeIf { it.maskIndex == geometry.maskIndex }
                geometry.vertices.forEachIndexed { index, point ->
                    if (vertex?.vertexIndex == index) {
                        drawCircle(Color.White, radius = vertexRadius, center = point)
                        drawCircle(outline, radius = vertexRadius, center = point, style = Stroke(width = lineWidth))
                    } else {
                        drawCircle(outline, radius = vertexRadius, center = point)
                    }
                }
                if (vertex != null && vertex.vertexIndex in geometry.vertices.indices) {
                    val index = vertex.vertexIndex
                    drawLine(handleColor, geometry.vertices[index], geometry.handleIn[index], lineWidth)
                    drawLine(handleColor, geometry.vertices[index], geometry.handleOut[index], lineWidth)
                    drawCircle(handleColor, radius = handleRadius, center = geometry.handleIn[index])
                    drawCircle(handleColor, radius = handleRadius, center = geometry.handleOut[index])
                }
            }
        }
    }
}

private const val MASK_PATH_SEGMENT_STEPS = 24
private const val MASK_ELLIPSE_SEGMENT_STEPS = 96

private data class MaskOverlayTransform(
    val scale: Float,
    val translateX: Float,
    val translateY: Float,
    val rotate: Float,
)

private data class MaskVertexSelection(
    val maskIndex: Int,
    val vertexIndex: Int,
)

private data class MaskScreenGeometry(
    val maskIndex: Int,
    val mask: RustMaskEffect,
    val transform: MaskOverlayTransform,
    val outline: List<Offset>,
    val vertices: List<Offset>,
    val handleIn: List<Offset>,
    val handleOut: List<Offset>,
)

private data class MaskHandleHit(
    val geometry: MaskScreenGeometry,
    val vertexIndex: Int,
    val out: Boolean,
)

private data class MaskVertexHit(
    val geometry: MaskScreenGeometry,
    val vertexIndex: Int,
)

private fun maskCurveValue(
    curve: RustKeyframeCurve,
    index: Int,
    name: String,
    legacy: String,
    localUs: Long,
): Float? {
    curve.evaluate(KeyframeParams.maskParam(index, name), localUs)?.let { return it }
    if (index == 0) return curve.evaluate(legacy, localUs)
    return null
}

private fun maskOverlayTransform(
    mask: RustMaskEffect,
    curve: RustKeyframeCurve,
    index: Int,
    localUs: Long,
): MaskOverlayTransform {
    val stored = mask.transform
    return MaskOverlayTransform(
        scale = maskCurveValue(curve, index, "scale", KeyframeParams.MASK_SCALE, localUs) ?: stored.scale,
        translateX = maskCurveValue(curve, index, "translate_x", KeyframeParams.MASK_TRANSLATE_X, localUs)
            ?: stored.translateX,
        translateY = maskCurveValue(curve, index, "translate_y", KeyframeParams.MASK_TRANSLATE_Y, localUs)
            ?: stored.translateY,
        rotate = maskCurveValue(curve, index, "rotate", KeyframeParams.MASK_ROTATE, localUs) ?: stored.rotate,
    )
}

private fun mapScreenMaskPoint(
    x: Float,
    y: Float,
    transform: MaskOverlayTransform,
    contentArea: Rect,
): Offset {
    val nx = (x - 0.5f) * transform.scale + 0.5f + transform.translateX
    val ny = (y - 0.5f) * transform.scale + 0.5f + transform.translateY
    return mapTransformedScreenMaskPoint(nx, ny, transform, contentArea)
}

private fun rotateScreenVector(x: Float, y: Float, rotate: Float): Offset {
    val radians = (rotate * PI / 180.0).toFloat()
    val sinRotation = sin(radians)
    val cosRotation = cos(radians)
    return Offset(x * cosRotation - y * sinRotation, x * sinRotation + y * cosRotation)
}

private fun mapTransformedScreenMaskPoint(
    nx: Float,
    ny: Float,
    transform: MaskOverlayTransform,
    contentArea: Rect,
): Offset {
    val rotated = rotateScreenVector(
        (nx - 0.5f) * contentArea.width,
        (ny - 0.5f) * contentArea.height,
        transform.rotate,
    )
    return Offset(
        contentArea.left + contentArea.width * 0.5f + rotated.x,
        contentArea.top + contentArea.height * 0.5f + rotated.y,
    )
}

private fun unmapMaskPoint(
    position: Offset,
    transform: MaskOverlayTransform,
    contentArea: Rect,
): Offset {
    val width = contentArea.width.coerceAtLeast(1e-6f)
    val height = contentArea.height.coerceAtLeast(1e-6f)
    val scale = if (transform.scale.isFinite() && abs(transform.scale) > 1e-4f) transform.scale else 1f
    val rotated = rotateScreenVector(
        position.x - contentArea.left - contentArea.width * 0.5f,
        position.y - contentArea.top - contentArea.height * 0.5f,
        -transform.rotate,
    )
    return Offset(
        (rotated.x / width - transform.translateX) / scale + 0.5f,
        (rotated.y / height - transform.translateY) / scale + 0.5f,
    )
}

private fun cubicPoint(p0: Offset, c1: Offset, c2: Offset, p3: Offset, t: Float): Offset {
    val u = 1f - t
    val a = u * u * u
    val b = 3f * u * u * t
    val c = 3f * u * t * t
    val d = t * t * t
    return Offset(
        p0.x * a + c1.x * b + c2.x * c + p3.x * d,
        p0.y * a + c1.y * b + c2.y * c + p3.y * d,
    )
}

private fun appendCubicSamples(
    out: MutableList<Offset>,
    p0: Offset,
    c1: Offset,
    c2: Offset,
    p3: Offset,
    steps: Int,
) {
    for (step in 1..steps) {
        out += cubicPoint(p0, c1, c2, p3, step.toFloat() / steps)
    }
}

private fun ellipseOutline(
    centre: Offset,
    radiusX: Float,
    radiusY: Float,
    rotate: Float,
    steps: Int,
): List<Offset> {
    val radians = (rotate * PI / 180.0).toFloat()
    val sinRotation = sin(radians)
    val cosRotation = cos(radians)
    return (0 until steps).map { step ->
        val angle = step.toFloat() / steps * 2f * PI.toFloat()
        val x = radiusX * cos(angle)
        val y = radiusY * sin(angle)
        Offset(
            centre.x + x * cosRotation - y * sinRotation,
            centre.y + x * sinRotation + y * cosRotation,
        )
    }
}

private fun maskScreenGeometry(
    mask: RustMaskEffect,
    maskIndex: Int,
    curve: RustKeyframeCurve,
    localUs: Long,
    contentArea: Rect,
    renderWidth: Float,
    renderHeight: Float,
): MaskScreenGeometry? {
    val shape = (mask.source as? RustShapeMaskSource)?.shape ?: return null
    val transform = maskOverlayTransform(mask, curve, maskIndex, localUs)
    val expandX = mask.expansion / renderWidth
    val expandY = mask.expansion / renderHeight
    return when (shape) {
        is RustPathMaskShape -> {
            val vertices = shape.vertices
            if (vertices.size < 2) return null
            val entries = vertices.map { mapScreenMaskPoint(it.p.x, it.p.y, transform, contentArea) }
            val handleIn = vertices.map {
                mapScreenMaskPoint(it.p.x + it.tIn.x, it.p.y + it.tIn.y, transform, contentArea)
            }
            val handleOut = vertices.map {
                mapScreenMaskPoint(it.p.x + it.tOut.x, it.p.y + it.tOut.y, transform, contentArea)
            }
            val outline = ArrayList<Offset>(vertices.size * MASK_PATH_SEGMENT_STEPS)
            outline += entries[0]
            val segments = if (shape.closed) vertices.size else vertices.size - 1
            for (i in 0 until segments) {
                val j = (i + 1) % vertices.size
                appendCubicSamples(outline, entries[i], handleOut[i], handleIn[j], entries[j], MASK_PATH_SEGMENT_STEPS)
            }
            if (!shape.closed) {
                val last = vertices.size - 1
                appendCubicSamples(outline, entries[last], handleOut[last], handleIn[0], entries[0], MASK_PATH_SEGMENT_STEPS)
            }
            val expanded = offsetClosedOutline(outline, expandX * contentArea.width)
            MaskScreenGeometry(maskIndex, mask, transform, expanded, entries, handleIn, handleOut)
        }
        is RustRectangleMaskShape -> {
            val left = shape.left.coerceIn(0f, 1f)
            val top = shape.top.coerceIn(0f, 1f)
            val right = shape.right.coerceIn(0f, 1f)
            val bottom = shape.bottom.coerceIn(0f, 1f)
            val centreX = (left + right) / 2f
            val centreY = (top + bottom) / 2f
            val tcx = (centreX - 0.5f) * transform.scale + 0.5f + transform.translateX
            val tcy = (centreY - 0.5f) * transform.scale + 0.5f + transform.translateY
            val halfWidth = (abs((right - left) * transform.scale / 2f) + expandX).coerceAtLeast(0f)
            val halfHeight = (abs((bottom - top) * transform.scale / 2f) + expandY).coerceAtLeast(0f)
            val outline = listOf(
                mapTransformedScreenMaskPoint(tcx - halfWidth, tcy - halfHeight, transform, contentArea),
                mapTransformedScreenMaskPoint(tcx + halfWidth, tcy - halfHeight, transform, contentArea),
                mapTransformedScreenMaskPoint(tcx + halfWidth, tcy + halfHeight, transform, contentArea),
                mapTransformedScreenMaskPoint(tcx - halfWidth, tcy + halfHeight, transform, contentArea),
            )
            MaskScreenGeometry(maskIndex, mask, transform, outline, emptyList(), emptyList(), emptyList())
        }
        is RustEllipseMaskShape -> {
            val centre = mapScreenMaskPoint(
                shape.centerX.coerceIn(0f, 1f),
                shape.centerY.coerceIn(0f, 1f),
                transform,
                contentArea,
            )
            val normRadiusX = (shape.radiusX.coerceIn(0f, 0.5f) * transform.scale).coerceAtLeast(0.001f)
            val normRadiusY = (shape.radiusY.coerceIn(0f, 0.5f) * transform.scale).coerceAtLeast(0.001f)
            val radiusX = ((normRadiusX + expandX) * contentArea.width).coerceAtLeast(0f)
            val radiusY = ((normRadiusY + expandY) * contentArea.height).coerceAtLeast(0f)
            val outline = ellipseOutline(centre, radiusX, radiusY, transform.rotate, MASK_ELLIPSE_SEGMENT_STEPS)
            MaskScreenGeometry(maskIndex, mask, transform, outline, emptyList(), emptyList(), emptyList())
        }
    }
}

private fun offsetClosedOutline(points: List<Offset>, distance: Float): List<Offset> {
    if (points.size < 3 || distance == 0f) return points
    var area = 0f
    var previous = points.last()
    for (point in points) {
        area += previous.x * point.y - point.x * previous.y
        previous = point
    }
    val sign = if (area >= 0f) 1f else -1f
    return points.mapIndexed { index, point ->
        val before = points[(index + points.size - 1) % points.size]
        val after = points[(index + 1) % points.size]
        val dx = (after.x - before.x) * sign
        val dy = (after.y - before.y) * sign
        val length = hypot(dx, dy)
        if (length <= 1e-6f) point else Offset(point.x + dy / length * distance, point.y - dx / length * distance)
    }
}

private fun polygonContains(points: List<Offset>, position: Offset): Boolean {
    if (points.size < 3) return false
    var inside = false
    var previous = points.last()
    for (point in points) {
        if ((point.y > position.y) != (previous.y > position.y)) {
            val crossingX = previous.x + (position.y - previous.y) / (point.y - previous.y) * (point.x - previous.x)
            if (position.x < crossingX) inside = !inside
        }
        previous = point
    }
    return inside
}

private fun distanceToSegment(position: Offset, start: Offset, end: Offset): Float {
    val dx = end.x - start.x
    val dy = end.y - start.y
    val lengthSquared = dx * dx + dy * dy
    val t = if (lengthSquared > 0f) {
        (((position.x - start.x) * dx + (position.y - start.y) * dy) / lengthSquared).coerceIn(0f, 1f)
    } else {
        0f
    }
    return hypot(position.x - (start.x + dx * t), position.y - (start.y + dy * t))
}

private fun distanceToClosedPolygon(points: List<Offset>, position: Offset): Float {
    if (points.isEmpty()) return Float.MAX_VALUE
    var best = Float.MAX_VALUE
    for (index in points.indices) {
        best = minOf(best, distanceToSegment(position, points[index], points[(index + 1) % points.size]))
    }
    return best
}

private fun mirroredTangent(dragged: Offset, opposite: RustMaskPoint): RustMaskPoint {
    val length = hypot(dragged.x, dragged.y)
    if (length <= 1e-5f) return opposite
    val oppositeLength = hypot(opposite.x, opposite.y)
    if (oppositeLength <= 1e-5f) return RustMaskPoint(0f, 0f)
    return RustMaskPoint(-dragged.x / length * oppositeLength, -dragged.y / length * oppositeLength)
}


