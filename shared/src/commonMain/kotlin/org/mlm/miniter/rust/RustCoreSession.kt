package org.mlm.miniter.rust

import org.mlm.miniter.engine.ImageData
import org.mlm.miniter.engine.VideoInfo


data class BeatTrack(
    val onsetsMs: List<Long> = emptyList(),
    val windowEnergy: List<Float> = emptyList(),
    val windowMs: Int = 20,
) {
    /** Snap [timeMs] to the nearest onset within [toleranceMs], if any. */
    fun snap(timeMs: Long, toleranceMs: Long): Long? =
        onsetsMs
            .map { it to kotlin.math.abs(it - timeMs) }
            .filter { (_, dist) -> dist <= toleranceMs }
            .minByOrNull { (_, dist) -> dist }
            ?.first
}

expect val isWebCodecsHardwareAccelerated: Boolean

expect val supportedHwCodecs: List<String>

data class UndoHistoryEntry(
    val label: String,
    val applied: Boolean,
)

expect class RustCoreSession {
    constructor(projectName: String)

    fun toJson(): String
    fun dispatch(commandJson: String): Boolean
    fun dispatchWithLabel(commandJson: String, label: String): Boolean
    fun beginEdit(label: String)
    fun dispatchOpen(commandJson: String): Boolean
    fun commitEdit()
    fun cancelEdit(): Boolean

    fun undo(): Boolean
    fun redo(): Boolean
    fun canUndo(): Boolean
    fun canRedo(): Boolean
    fun undoLabel(): String?
    fun redoLabel(): String?
    fun undoDepth(): UInt
    fun redoDepth(): UInt
    fun historyEntries(): List<UndoHistoryEntry>
    fun jumpToHistory(index: Int): Boolean
    fun transactionOpen(): Boolean

    fun playheadUs(): Long
    fun setPlayheadUs(us: Long)

    fun renderPlanAtPlayhead(width: Int, height: Int): String
    fun validateRenderPlanAtPlayhead(width: Int, height: Int): String
    fun durationUs(): Long
    fun predictedSpeedCurveDurationUs(clipId: String, keyframesJson: String): Long

    /// Register raw font bytes for overlay shaping, under a family alias the
    /// preview addresses. Null when the bytes are not a usable font.
    fun registerPreviewFont(bytes: ByteArray): String?

    /// Shape overlay text into outline commands: `[min_x f32][min_y f32][max_x f32]
    /// [max_y f32][count u32]` then `[tag u8][f32 x][f32 y]` per command, y-down,
    /// px, origin at the first line's baseline start. `align` is 0 left, 1 centre,
    /// 2 right.
    fun shapePreviewText(
        text: String,
        family: String?,
        size: Float,
        bold: Boolean,
        italic: Boolean,
        align: Int,
    ): ByteArray

    companion object {
        fun fromJson(json: String): RustCoreSession
        fun probeAudio(path: String): String
        fun extractWaveform(path: String, buckets: Int): String
        fun detectBeats(path: String): BeatTrack
        fun probeVideo(path: String): VideoInfo
        fun applyMasks(rgba: ByteArray, width: Int, height: Int, masksJson: String): ByteArray
        suspend fun extractThumbnail(path: String, timestampUs: Long, hardwareAcceleration: Boolean, width: Int, height: Int): ImageData
        suspend fun extractThumbnails(path: String, count: Int, durationUs: Long, hardwareAcceleration: Boolean, width: Int, height: Int): List<ImageData>
        fun exportProjectJson(projectJson: String, outputPath: String): Boolean
        fun cancelExport()
        fun exportProgress(): UInt
        fun exportPreviewFrame(): ImageData?
        fun clearExportPreview()
        fun wasExportHardwareAccelerated(): Boolean
        fun subtitleTextAt(path: String, timestampUs: Long): String?
    }
}
