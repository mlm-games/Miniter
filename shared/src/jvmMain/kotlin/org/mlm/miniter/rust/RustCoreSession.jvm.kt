package org.mlm.miniter.rust

import io.github.aakira.napier.Napier
import org.mlm.miniter.engine.ImageData
import org.mlm.miniter.engine.VideoInfo
import org.mlm.miniter.ffi.EditorHandle as NativeEditorHandle
import org.mlm.miniter.ffi.applyMasks as nativeApplyMasks
import org.mlm.miniter.ffi.cancelExport as nativeCancelExport
import org.mlm.miniter.ffi.clearExportPreview as nativeClearExportPreview
import org.mlm.miniter.ffi.detectBeats as nativeDetectBeats
import org.mlm.miniter.ffi.exportPreviewFrame as nativeExportPreviewFrame
import org.mlm.miniter.ffi.exportProgress as nativeExportProgress
import org.mlm.miniter.ffi.exportProjectJson as nativeExportProjectJson
import org.mlm.miniter.ffi.extractThumbnail as nativeExtractThumbnail
import org.mlm.miniter.ffi.extractThumbnails as nativeExtractThumbnails
import org.mlm.miniter.ffi.extractWaveform as nativeExtractWaveform
import org.mlm.miniter.ffi.registerPreviewFont as nativeRegisterPreviewFont
import org.mlm.miniter.ffi.shapePreviewText as nativeShapePreviewText
import org.mlm.miniter.ffi.probeAudio as nativeProbeAudio
import org.mlm.miniter.ffi.probeVideo as nativeProbeVideo
import org.mlm.miniter.ffi.subtitleTextAt as nativeSubtitleTextAt
import org.mlm.miniter.ffi.wasExportHardwareAccelerated as nativeWasExportHardwareAccelerated

actual class RustCoreSession private constructor(
    private val handle: NativeEditorHandle,
) {
    actual constructor(projectName: String) : this(
        NativeEditorHandle(projectName)
    )

    actual fun toJson(): String = handle.toJson()

    actual fun dispatch(commandJson: String): Boolean =
        handle.dispatch(commandJson)

    actual fun dispatchWithLabel(commandJson: String, label: String): Boolean =
        handle.dispatchWithLabel(commandJson, label)

    actual fun beginEdit(label: String) {
        handle.beginEdit(label)
    }

    actual fun dispatchOpen(commandJson: String): Boolean =
        handle.dispatchOpen(commandJson)

    actual fun commitEdit() {
        handle.commitEdit()
    }

    actual fun cancelEdit(): Boolean = handle.cancelEdit()

    actual fun undo(): Boolean = handle.undo()

    actual fun redo(): Boolean = handle.redo()

    actual fun canUndo(): Boolean = handle.canUndo()

    actual fun canRedo(): Boolean = handle.canRedo()

    actual fun undoLabel(): String? = handle.undoLabel()

    actual fun redoLabel(): String? = handle.redoLabel()

    actual fun undoDepth(): UInt = handle.undoDepth()

    actual fun redoDepth(): UInt = handle.redoDepth()

    actual fun historyEntries(): List<UndoHistoryEntry> =
        handle.historyEntries().map { UndoHistoryEntry(label = it.label, applied = it.applied) }

    actual fun jumpToHistory(index: Int): Boolean = handle.jumpToHistory(index.toUInt())

    actual fun transactionOpen(): Boolean = handle.transactionOpen()

    actual fun playheadUs(): Long = handle.playheadUs()

    actual fun setPlayheadUs(us: Long) {
        handle.setPlayheadUs(us)
    }

    actual fun renderPlanAtPlayhead(width: Int, height: Int): String =
        handle.renderPlanAtPlayhead(width.toUInt(), height.toUInt())

    actual fun validateRenderPlanAtPlayhead(width: Int, height: Int): String =
        handle.validateRenderPlanAtPlayhead(width.toUInt(), height.toUInt())

    actual fun durationUs(): Long = handle.durationUs()

    actual fun predictedSpeedCurveDurationUs(clipId: String, keyframesJson: String): Long =
        handle.predictedSpeedCurveDurationUs(clipId, keyframesJson)

    actual fun registerPreviewFont(bytes: ByteArray): String? =
        nativeRegisterPreviewFont(bytes)

    actual fun shapePreviewText(
        text: String,
        family: String?,
        size: Float,
        bold: Boolean,
        italic: Boolean,
        align: Int,
    ): ByteArray =
        nativeShapePreviewText(text, family, size, bold, italic, align.toUByte())

    actual companion object {
        actual fun fromJson(json: String): RustCoreSession =
            RustCoreSession(NativeEditorHandle.fromJson(json))

        actual fun probeAudio(path: String): String =
            nativeProbeAudio(path)

        actual fun extractWaveform(path: String, buckets: Int): String =
            nativeExtractWaveform(path, buckets.toUInt())

        actual fun detectBeats(path: String): BeatTrack {
            val result = nativeDetectBeats(path)
            return BeatTrack(
                onsetsMs = result.onsetsMs.toList().map { it.toLong() },
                windowEnergy = result.windowEnergy.toList(),
                windowMs = result.windowMs.toInt(),
            )
        }

        actual fun probeVideo(path: String): VideoInfo {
            val result = nativeProbeVideo(path)
            if (result.durationUs == 0L && result.width > 0u) {
                Napier.w("probeVideo returned 0 duration for file with valid dimensions: $path (codec=${result.videoCodec})")
            }
            return VideoInfo(
                durationMs = result.durationUs / 1000L,
                width = result.width.toInt(),
                height = result.height.toInt(),
                frameRate = result.frameRate,
                videoBitrate = result.videoBitrate.toInt(),
                audioChannels = result.audioChannels.toInt(),
                audioSampleRate = result.audioSampleRate.toInt(),
                audioCodecName = null,
                videoCodecName = result.videoCodec,
                hasAudio = result.hasAudio,
                hasVideo = result.width > 0u && result.height > 0u,
                videoDecoderAvailable = result.videoDecoderAvailable,
                hardwareAccelerationRequired = result.hardwareAccelerationRequired,
            )
        }

        actual fun applyMasks(rgba: ByteArray, width: Int, height: Int, masksJson: String): ByteArray =
            nativeApplyMasks(rgba, width.toUInt(), height.toUInt(), masksJson)

        actual suspend fun extractThumbnail(path: String, timestampUs: Long, hardwareAcceleration: Boolean, width: Int, height: Int): ImageData {
            val frame = nativeExtractThumbnail(path, timestampUs, hardwareAcceleration, width.toUInt(), height.toUInt())
            return ImageData.create(
                width = frame.width.toInt(),
                height = frame.height.toInt(),
                pixels = frame.rgba,
            )
        }

        actual suspend fun extractThumbnails(path: String, count: Int, durationUs: Long, hardwareAcceleration: Boolean, width: Int, height: Int): List<ImageData> {
            return nativeExtractThumbnails(path, count.toUInt(), durationUs, hardwareAcceleration, width.toUInt(), height.toUInt()).map { frame ->
                ImageData.create(
                    width = frame.width.toInt(),
                    height = frame.height.toInt(),
                    pixels = frame.rgba,
                )
            }
        }

        actual fun exportProjectJson(projectJson: String, outputPath: String): Boolean =
            nativeExportProjectJson(projectJson, outputPath)

        actual fun cancelExport() {
            nativeCancelExport()
        }

        actual fun exportProgress(): UInt =
            nativeExportProgress()

        actual fun exportPreviewFrame(): ImageData? {
            val frame = nativeExportPreviewFrame() ?: return null
            return ImageData.create(
                width = frame.width.toInt(),
                height = frame.height.toInt(),
                pixels = frame.rgba,
            )
        }

        actual fun clearExportPreview() {
            nativeClearExportPreview()
        }

        actual fun wasExportHardwareAccelerated(): Boolean =
            nativeWasExportHardwareAccelerated()

        actual fun subtitleTextAt(path: String, timestampUs: Long): String? =
            nativeSubtitleTextAt(path, timestampUs)
    }
}

actual val isWebCodecsHardwareAccelerated: Boolean = false

actual val supportedHwCodecs: List<String> = emptyList()
