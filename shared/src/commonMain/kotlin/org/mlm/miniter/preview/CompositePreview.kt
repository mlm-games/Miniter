package org.mlm.miniter.preview

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.mlm.miniter.engine.ImageData
import org.mlm.miniter.engine.PlatformFrameGrabber
import kotlinx.coroutines.Dispatchers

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

/**
 * One worker, at most one render in flight and one pending wake-up.
 *
 * The two jobs the old preview loop conflated are separated here:
 * publication decides whether a finished frame may be shown (an old scene,
 * viewport or seek must never reach the screen), while the worker runs the
 * render to completion, because a synchronous native render cannot be
 * interrupted by a coroutine timeout.
 *
 * Acceptance rules, per [submit]'s caller state:
 * - paused or scrubbing: only the newest request may publish;
 * - playing: every completed render whose identity is still current
 *   publishes, in submission order. Lag behind the newest submitted time
 *   is bounded by the serial worker itself (one render duration), and
 *   discarding slower renders instead would publish nothing at all for
 *   any scene whose render takes longer than the tick rate;
 * - a seek, edit, resize or playback-route change bumps the presentation epoch,
 *   and everything from the previous epoch is dropped.
 */
class CompositePreviewQueue(
    ownerScope: CoroutineScope,
    private val backend: CompositeBackend,
    private val maxPreviewPixels: Long = MAX_PREVIEW_PIXELS,
) {
    init {
        require(maxPreviewPixels > 0)
    }

    /** The request travels through the conflated channel, so the worker holds
     *  what it renders, and the newest one submitted is published as state (a
     *  StateFlow is the only thing that is atomic on every target, wasm
     *  included). The worker therefore never reads a field the owner is writing. */
    private val pending = Channel<CompositeRequest>(Channel.CONFLATED)

    private val latest = MutableStateFlow<CompositeRequest?>(null)
    private var closed = false

    private val _frame = MutableStateFlow<CompositedFrame?>(null)
    val frame: StateFlow<CompositedFrame?> = _frame.asStateFlow()

    private val _error = MutableStateFlow<Throwable?>(null)
    val error: StateFlow<Throwable?> = _error.asStateFlow()

    private val worker = ownerScope.launch {
        try {
            for (request in pending) {
                val image = try {
                    withContext(Dispatchers.Default) { backend.render(request) }
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (failure: Exception) {
                    _error.value = failure
                    null
                } ?: continue

                val previous = _frame.value
                val newest = latest.value
                val acceptable = when {
                    // A request from a different scene, viewport, epoch or route
                    // must never reach the screen.
                    newest == null || newest.identity != request.identity -> false
                    newest.playing != request.playing -> false
                    // Paused and scrubbing: only the newest request may show.
                    !request.playing -> newest.timeUs == request.timeUs
                    // Continuous playback: publish completed renders in
                    // order. The serial worker plus conflated pending
                    // channel already bound how stale a completed render
                    // can be (one render duration); rejecting by lag
                    // instead starved every scene slower than the bound.
                    else -> {
                        previous == null ||
                            previous.identity != request.identity ||
                            request.timeUs >= previous.timeUs
                    }
                }

                if (acceptable) {
                    _frame.value = CompositedFrame(
                        identity = request.identity,
                        timeUs = request.timeUs,
                        image = image,
                    )
                    _error.value = null
                }
            }
        } finally {
            backend.release()
        }
    }

    /** Ask for a frame. Only the owner calls this, so `lastIdentity` and the
     *  shown frame are only ever touched from one place. */
    fun submit(request: CompositeRequest) {
        check(!closed && worker.isActive)
        require(request.size.area <= maxPreviewPixels)

        // Only a scene or size change invalidates the shown frame. Epoch and
        // playing flips (play/pause included) keep the last frame on screen
        // until its replacement publishes: clearing here flashed to the
        // surface/black on every play, pause and subtitle cue, and the
        // route underneath drew its text at a different scale, so overlays
        // visibly changed size across the flip.
        val shown = _frame.value
        if (shown == null || shown.identity.scene != request.identity.scene ||
            shown.identity.size != request.identity.size
        ) {
            _frame.value = null
            _error.value = null
        }

        latest.value = request
        check(pending.trySend(request).isSuccess)
    }

    /** Invalidate what is shown: the scene, viewport, epoch or route changed. */
    fun invalidate() {
        latest.value = null
        _frame.value = null
        _error.value = null
    }

    suspend fun closeAndJoin() {
        if (!closed) {
            closed = true
            invalidate()
            pending.close()
        }
        withContext(NonCancellable) { worker.join() }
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