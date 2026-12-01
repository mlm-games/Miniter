package org.mlm.miniter.engine

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import org.mlm.miniter.platform.PlatformFileSystem
import org.mlm.miniter.platform.synchronized as platformSynchronized
import org.mlm.miniter.rust.RustCoreSession
import org.mlm.miniter.rust.WasmEditorHandle
import org.mlm.miniter.rust.readU32Le
import org.mlm.miniter.rust.toByteArray

actual class PlatformFrameGrabber actual constructor() {
    private val mutex = Mutex()
    private val guard = Any()
    private var currentPath: String? = null
    private var invalidateEpoch = 0L
    private var compositeHandle: WasmEditorHandle? = null

    actual suspend fun open(path: String) {
        mutex.withLock {
            val epoch = platformSynchronized(guard) { invalidateEpoch }
            val localPath = PlatformFileSystem.stageForNativeAccess(path)
            platformSynchronized(guard) {
                if (epoch == invalidateEpoch) {
                    currentPath = localPath
                }
            }
        }
    }

    actual suspend fun grabFrame(
        timestampMs: Long,
        width: Int,
        height: Int,
        hardwareAcceleration: Boolean,
    ): ImageData? = withContext(Dispatchers.Default) {
        val path = platformSynchronized(guard) { currentPath } ?: return@withContext null

        try {
            val frame = RustCoreSession.extractThumbnail(path, timestampMs * 1000L, hardwareAcceleration)
            val finalW = if (width > 0) width else frame.width
            val finalH = if (height > 0) height else frame.height
            if (frame.width != finalW || frame.height != finalH) {
                return@withContext scaleRgbaToImageData(frame.pixels, frame.width, frame.height, finalW, finalH)
            }

            ImageData.create(frame.width, frame.height, frame.pixels)
        } catch (_: Throwable) {
            null
        }
    }

    actual suspend fun openProject(projectJson: String) {
        compositeHandle = WasmEditorHandle.fromJson(projectJson)
    }

    actual suspend fun grabCompositeFrame(
        timestampUs: Long,
        width: Int,
        height: Int,
        hardwareAcceleration: Boolean,
        ignoreCropClipId: String?,
    ): ImageData? = withContext(Dispatchers.Default) {
        val handle = compositeHandle ?: return@withContext null
        try {
            // Binary frame: [width u32][height u32][rgba]. The JSON/base64
            // envelope this replaced carried 4/3 the pixels and a JSON parse per
            // frame; the JS helper moves the typed array in one pass.
            val typed = handle.renderPreviewFrameBytes(
                timestampUs.toDouble(),
                width.toDouble(),
                height.toDouble(),
                hardwareAcceleration,
                ignoreCropClipId ?: "",
            )
            val bytes = typed.toByteArray()
            if (bytes.size < 8) return@withContext null
            val frameWidth = bytes.readU32Le(0)
            val frameHeight = bytes.readU32Le(4)
            val pixels = bytes.copyOfRange(8, bytes.size)
            if (pixels.size == frameWidth * frameHeight * 4) {
                ImageData.create(frameWidth, frameHeight, pixels)
            } else {
                null
            }
        } catch (_: Throwable) {
            null
        }
    }

    actual fun release() {
        platformSynchronized(guard) {
            invalidateEpoch++
            currentPath = null
        }
        compositeHandle = null
    }
}

private fun scaleRgbaToImageData(
    src: ByteArray,
    srcW: Int,
    srcH: Int,
    dstW: Int,
    dstH: Int,
): ImageData {
    val dst = ByteArray(dstW * dstH * 4)
    for (y in 0 until dstH) {
        val srcY = y * srcH / dstH
        for (x in 0 until dstW) {
            val srcX = x * srcW / dstW
            val si = (srcY * srcW + srcX) * 4
            val di = (y * dstW + x) * 4
            dst[di] = src[si]
            dst[di + 1] = src[si + 1]
            dst[di + 2] = src[si + 2]
            dst[di + 3] = src[si + 3]
        }
    }
    return ImageData.create(dstW, dstH, dst)
}
