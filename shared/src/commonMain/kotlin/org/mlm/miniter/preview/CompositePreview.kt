package org.mlm.miniter.preview

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.channels.ClosedReceiveChannelException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.selects.select
import kotlinx.coroutines.withContext
import org.mlm.miniter.engine.ImageData
import org.mlm.miniter.engine.PlatformFrameGrabber
import kotlinx.coroutines.Dispatchers
import kotlin.time.TimeSource

/** Which scene a frame belongs to: a session, and a revision within it. */
data class SceneVersion(
    val session: Long,
    val revision: Long,
)

/**
 * One published scene: the immutable project JSON captured when the revision
 * was published, so a preview frame never re-serializes the project to find out
 * whether it changed.
 */
data class PreviewScene(
    val version: SceneVersion,
    val projectJson: String,
)

/** Buffer dimensions, in pixels. */
data class PixelSize(
    val width: Int,
    val height: Int,
) {
    init {
        require(width > 0 && height > 0)
    }

    val area: Long
        get() = width.toLong() * height.toLong()
}

/** The largest preview buffer the queue accepts, in pixels. The panel sizes
 *  paused frames up to this (supersampled) and playback frames to half of it;
 *  [CompositePreviewQueue.submit] rejects anything larger, so the two caps
 *  must come from this one constant or a paused submit crashes the panel. */
const val MAX_PREVIEW_PIXELS: Long = 4_194_304L

/** Everything a rendered frame is identified by, for accept/reject decisions. */
data class FrameIdentity(
    val scene: SceneVersion,
    val presentationEpoch: Long,
    val size: PixelSize,
    val playing: Boolean,
)

data class CompositeRequest(
    val scene: PreviewScene,
    val presentationEpoch: Long,
    val timeUs: Long,
    val size: PixelSize,
    val playing: Boolean,
    val hardwareAcceleration: Boolean = true,
    val ignoreCropClipId: String? = null,
) {
    init {
        require(timeUs >= 0)
    }

    val identity = FrameIdentity(
        scene = scene.version,
        presentationEpoch = presentationEpoch,
        size = size,
        playing = playing,
    )
}

data class CompositedFrame(
    val identity: FrameIdentity,
    val timeUs: Long,
    val image: ImageData,
)

/** One implementation of "render a composite frame", backed by the real thing. */
interface CompositeBackend {
    suspend fun render(request: CompositeRequest): ImageData?

    fun release()
}

/**
 * The existing renderer: Rust, through [PlatformFrameGrabber], with the
 * transport it already has (CPU pixels in an [ImageData], copied once at the
 * boundary). Not a GPU path; that is a later, separately owned change.
 */
class ExistingRustCompositeBackend : CompositeBackend {
    private val grabber = PlatformFrameGrabber()
    private var loadedScene: SceneVersion? = null

    override suspend fun render(request: CompositeRequest): ImageData? {
        if (loadedScene != request.scene.version) {
            grabber.openProject(request.scene.projectJson)
            loadedScene = request.scene.version
        }
        return grabber.grabCompositeFrame(
            timestampUs = request.timeUs,
            width = request.size.width,
            height = request.size.height,
            hardwareAcceleration = request.hardwareAcceleration,
            ignoreCropClipId = request.ignoreCropClipId,
        )
    }

    override fun release() {
        grabber.release()
        loadedScene = null
    }
}

private data class FrameCacheKey(
    val identity: FrameIdentity,
    val timeUs: Long,
)

/**
 * One worker renders, in priority order: the frame due now first, then the
 * frames playback will need next. Finished frames land in a bounded cache
 * keyed by (identity, time); the shown frame is the newest cached frame at
 * or before the newest submitted time, so prefetched frames appear exactly
 * when the playhead reaches them and the last shown frame is held while the
 * due frame renders. Queued work whose identity is no longer current, or
 * far behind/ahead of the playhead, is dropped without rendering.
 *
 * Paused/scrubbing submits only ever show their exact time. Playing submits
 * publish completed renders in order; lag is bounded by the worker itself.
 * A seek, edit, resize or route change bumps the presentation epoch (the
 * caller's identity), and everything from the previous epoch is dropped.
 */
class CompositePreviewQueue(
    ownerScope: CoroutineScope,
    private val backend: CompositeBackend,
    private val maxPreviewPixels: Long = MAX_PREVIEW_PIXELS,
) {
    init {
        require(maxPreviewPixels > 0)
    }

    private val pendingDue = Channel<CompositeRequest>(Channel.CONFLATED)
    private val pendingPrefetch = Channel<CompositeRequest>(
        Channel.BUFFERED,
        onBufferOverflow = BufferOverflow.DROP_OLDEST,
    )

    private val latest = MutableStateFlow<CompositeRequest?>(null)
    private val cache = MutableStateFlow<Map<FrameCacheKey, CompositedFrame>>(emptyMap())

    // Only the owner (submit/submitPrefetch caller) touches this set.
    private val prefetchWindow = mutableSetOf<FrameCacheKey>()

    // Only the worker touches this.
    private var heldPrefetch: CompositeRequest? = null

    private var closed = false

    private val _frame = MutableStateFlow<CompositedFrame?>(null)
    val frame: StateFlow<CompositedFrame?> = _frame.asStateFlow()

    private val _error = MutableStateFlow<Throwable?>(null)
    val error: StateFlow<Throwable?> = _error.asStateFlow()

    private val _renderCostSeconds = MutableStateFlow(0.0)
    val renderCostSeconds: StateFlow<Double> = _renderCostSeconds.asStateFlow()

    private val worker = ownerScope.launch {
        try {
            while (isActive) {
                val request = nextRequest() ?: break
                if (!isWanted(request)) {
                    if (request.playing) {
                        prefetchWindow.remove(FrameCacheKey(request.identity, request.timeUs))
                    }
                    continue
                }
                val started = TimeSource.Monotonic.markNow()
                val image = try {
                    withContext(Dispatchers.Default) { backend.render(request) }
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (failure: Exception) {
                    _error.value = failure
                    null
                }
                if (image == null) {
                    if (request.playing) {
                        prefetchWindow.remove(FrameCacheKey(request.identity, request.timeUs))
                    }
                    continue
                }
                val costSeconds = started.elapsedNow().inWholeMilliseconds / 1000.0
                if (costSeconds > 0.0) {
                    _renderCostSeconds.update { old ->
                        if (old <= 0.0) costSeconds else old * 0.9 + costSeconds * 0.1
                    }
                }
                val rendered = CompositedFrame(
                    identity = request.identity,
                    timeUs = request.timeUs,
                    image = image,
                )
                cache.update { insert(it, rendered) }
                publishBest()
            }
        } finally {
            backend.release()
        }
    }

    /** Ask for the frame due now. Only the owner calls this. */
    fun submit(request: CompositeRequest) {
        check(!closed && worker.isActive)
        require(request.size.area <= maxPreviewPixels)

        // Only a scene or size change invalidates the shown frame and cache.
        // Epoch and playing flips (play/pause included) keep the last frame
        // on screen until its replacement publishes: clearing here flashed
        // to the surface/black on every play, pause and subtitle cue, and
        // the route underneath drew its text at a different scale, so
        // overlays visibly changed size across the flip.
        val shown = _frame.value
        if (shown == null || shown.identity.scene != request.identity.scene ||
            shown.identity.size != request.identity.size
        ) {
            _frame.value = null
            _error.value = null
            cache.value = emptyMap()
            prefetchWindow.clear()
        }

        latest.value = request

        val exact = cache.value[FrameCacheKey(request.identity, request.timeUs)]
        if (exact != null) {
            _frame.value = exact
            _error.value = null
            return
        }
        if (request.playing) {
            val nearest = cache.value.entries
                .filter { it.key.identity == request.identity && it.key.timeUs < request.timeUs }
                .maxByOrNull { it.key.timeUs }?.value
            if (nearest != null &&
                (shown == null || shown.identity != nearest.identity ||
                    nearest.timeUs > shown.timeUs || shown.timeUs > request.timeUs)
            ) {
                _frame.value = nearest
            }
        }
        check(pendingDue.trySend(request).isSuccess)
    }

    /** Queue future frames in display order, behind the frame due now. */
    fun submitPrefetch(requests: List<CompositeRequest>) {
        if (closed) return
        val newest = latest.value ?: return
        val window = mutableSetOf<FrameCacheKey>()
        for (request in requests) {
            if (!request.playing || request.identity != newest.identity) continue
            val key = FrameCacheKey(request.identity, request.timeUs)
            window.add(key)
            if (cache.value.containsKey(key) || key in prefetchWindow) continue
            pendingPrefetch.trySend(request)
        }
        prefetchWindow.clear()
        prefetchWindow.addAll(window)
    }

    /** Whether the next [count] frames from [fromUs] at [stepUs] are cached. */
    fun hasFrames(fromUs: Long, stepUs: Long, count: Int): Boolean {
        val newest = latest.value ?: return false
        val cached = cache.value
        return (0 until count).all { i ->
            cached.containsKey(FrameCacheKey(newest.identity, fromUs + i * stepUs))
        }
    }

    /** Invalidate what is shown: the scene, viewport, epoch or route changed. */
    fun invalidate() {
        latest.value = null
        _frame.value = null
        _error.value = null
        cache.value = emptyMap()
        prefetchWindow.clear()
    }

    suspend fun closeAndJoin() {
        if (!closed) {
            closed = true
            invalidate()
            pendingDue.close()
            pendingPrefetch.close()
        }
        withContext(NonCancellable) { worker.join() }
    }

    private suspend fun nextRequest(): CompositeRequest? {
        while (true) {
            pendingDue.tryReceive().getOrNull()?.let { return it }
            heldPrefetch?.let {
                heldPrefetch = null
                return it
            }
            pendingPrefetch.tryReceive().getOrNull()?.let { return it }
            try {
                val picked = select {
                    pendingDue.onReceive { it }
                    pendingPrefetch.onReceive { won ->
                        heldPrefetch = won
                        pendingDue.tryReceive().getOrNull()
                    }
                }
                if (picked != null) return picked
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (closedChannel: ClosedReceiveChannelException) {
                return null
            }
        }
    }

    private fun isWanted(request: CompositeRequest): Boolean {
        val newest = latest.value ?: return false
        if (newest.identity != request.identity) return false
        if (!request.playing) return request.timeUs == newest.timeUs
        // The due channel is conflated, so a queued due request is already
        // the newest one; prefetches far behind or ahead of the playhead
        // (after a seek) are stale.
        return request.timeUs >= newest.timeUs - 2_000_000L &&
            request.timeUs <= newest.timeUs + 5_000_000L
    }

    private fun publishBest() {
        val newest = latest.value ?: return
        val candidate = cache.value.entries
            .filter {
                it.key.identity == newest.identity &&
                    it.key.timeUs <= newest.timeUs &&
                    (newest.playing || it.key.timeUs == newest.timeUs)
            }
            .maxByOrNull { it.key.timeUs }?.value ?: return
        val shown = _frame.value
        val exactDue = candidate.timeUs == newest.timeUs
        val shownAheadOfDue = shown != null && shown.identity == candidate.identity &&
            shown.timeUs > newest.timeUs
        if (shown == null || shown.identity != candidate.identity || exactDue ||
            shownAheadOfDue || candidate.timeUs >= shown.timeUs
        ) {
            _frame.value = candidate
            _error.value = null
        }
    }

    private fun insert(
        entries: Map<FrameCacheKey, CompositedFrame>,
        frame: CompositedFrame,
    ): Map<FrameCacheKey, CompositedFrame> {
        val merged = LinkedHashMap(entries)
        val key = FrameCacheKey(frame.identity, frame.timeUs)
        merged.remove(key)
        merged[key] = frame
        var bytes = merged.values.sumOf { it.image.pixels.size }
        val iterator = merged.entries.iterator()
        while ((merged.size > MAX_CACHED_FRAMES || bytes > MAX_CACHED_BYTES) &&
            merged.size > 1 && iterator.hasNext()
        ) {
            val eldest = iterator.next()
            bytes -= eldest.value.image.pixels.size
            iterator.remove()
        }
        return merged
    }

    private companion object {
        const val MAX_CACHED_FRAMES = 32
        const val MAX_CACHED_BYTES = 100_663_296
    }
}

/**
 * Size a preview buffer.
 *
 * The buffer is never larger than the display surface it is drawn into
 * ([viewport]) — that only wastes work and is upscaled again — and never larger
 * than [canvas], the project itself. [supersample] draws it finer than the
 * display surface so the platform scales it down instead of up: the paused
 * frame uses 2x for crisp scrubbing, playback uses 1x. The ceilings are sanity
 * bounds for pathological projects, not the thing that sizes a normal frame.
 */
fun choosePreviewSize(
    canvas: PixelSize,
    viewport: PixelSize,
    maxLongEdgePx: Int = 1280,
    maxPixels: Int = 1_048_576,
    supersample: Int = 1,
): PixelSize {
    require(maxLongEdgePx > 0)
    require(maxPixels > 0)

    val fit = minOf(
        1.0,
        viewport.width.toDouble() / canvas.width,
        viewport.height.toDouble() / canvas.height,
    )
    val ceiling = minOf(
        1.0,
        maxLongEdgePx.toDouble() / maxOf(canvas.width, canvas.height),
        kotlin.math.sqrt(maxPixels.toDouble() / canvas.area.toDouble()),
    )
    val scale = minOf(fit * supersample.coerceAtLeast(1), ceiling)

    return PixelSize(
        width = kotlin.math.floor(canvas.width * scale).toInt().coerceAtLeast(1),
        height = kotlin.math.floor(canvas.height * scale).toInt().coerceAtLeast(1),
    )
}
