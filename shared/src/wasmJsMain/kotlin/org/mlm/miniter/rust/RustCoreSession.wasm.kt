package org.mlm.miniter.rust

import io.github.aakira.napier.Napier
import kotlinx.coroutines.await
import kotlinx.serialization.SerializationException
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlin.js.JsAny
import kotlin.js.JsArray
import kotlin.js.JsString
import kotlin.js.ExperimentalWasmJsInterop
import org.mlm.miniter.engine.ImageData
import org.mlm.miniter.engine.VideoInfo
import kotlin.io.encoding.Base64
import kotlin.io.encoding.ExperimentalEncodingApi

private val wasmBridgeJson = Json {
    ignoreUnknownKeys = true
    classDiscriminator = "type"
}

@Serializable
private data class WasmVideoProbePayload(
    val durationUs: Long,
    val width: Int,
    val height: Int,
    val frameRate: Double,
    val videoCodec: String,
    val hasAudio: Boolean,
    val audioSampleRate: Int,
    val audioChannels: Int,
    val videoBitrate: Int,
    val videoDecoderAvailable: Boolean = true,
    val hardwareAccelerationRequired: Boolean = false,
)

@Serializable
private data class WasmFramePayload(
    val width: Int,
    val height: Int,
    val rgbaBase64: String,
    val ptsUs: Long = 0,
)

@Serializable
internal data class WasmExportPayload(
    val ok: Boolean,
    val bytesBase64: String,
    val fileName: String,
    val mimeType: String,
)

@Serializable
private data class WasmHistoryEntryPayload(
    val label: String = "",
    val applied: Boolean = false,
)

@OptIn(ExperimentalEncodingApi::class)
private fun decodeBase64ToBytes(encoded: String): ByteArray {
    if (encoded.isEmpty()) return ByteArray(0)
    return try {
        Base64.decode(encoded.trim())
    } catch (_: IllegalArgumentException) {
        try {
            Base64.decode(encoded.filterNot { it.isWhitespace() })
        } catch (_: IllegalArgumentException) {
            ByteArray(0)
        }
    }
}

private fun WasmFramePayload.toImageData(): ImageData {
    val safeWidth = width.coerceAtLeast(1)
    val safeHeight = height.coerceAtLeast(1)
    val decoded = decodeBase64ToBytes(rgbaBase64)
    return if (decoded.size == safeWidth * safeHeight * 4) {
        ImageData.create(safeWidth, safeHeight, decoded)
    } else {
        ImageData.create(1, 1, byteArrayOf(0, 0, 0, 0xFF.toByte()))
    }
}

actual class RustCoreSession private constructor(
    private val handle: WasmEditorHandle,
) {
    actual constructor(projectName: String) : this(WasmEditorHandle(projectName))

    actual fun toJson(): String = handle.toJson()

    actual fun dispatch(commandJson: String): Boolean = handle.dispatch(commandJson)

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
    actual fun undoDepth(): UInt = handle.undoDepth().toUInt()
    actual fun redoDepth(): UInt = handle.redoDepth().toUInt()

    actual fun historyEntries(): List<UndoHistoryEntry> {
        return try {
            wasmBridgeJson.decodeFromString<List<WasmHistoryEntryPayload>>(handle.historyEntries())
                .map { UndoHistoryEntry(label = it.label, applied = it.applied) }
        } catch (_: SerializationException) {
            emptyList()
        }
    }

    actual fun jumpToHistory(index: Int): Boolean = handle.jumpToHistory(index.toDouble())

    actual fun transactionOpen(): Boolean = handle.transactionOpen()

    actual fun playheadUs(): Long = handle.playheadUs().toLong()

    actual fun setPlayheadUs(us: Long) {
        handle.setPlayheadUs(us.toDouble())
    }

    actual fun registerPreviewFont(bytes: ByteArray): String? =
        handle.registerPreviewFont(Base64.encode(bytes))

    actual fun shapePreviewText(
        text: String,
        family: String?,
        size: Float,
        bold: Boolean,
        italic: Boolean,
        align: Int,
    ): ByteArray =
        handle.shapePreviewText(text, family, size.toDouble(), bold, italic, align.toDouble())
            .toByteArray()

    actual fun renderPlanAtPlayhead(width: Int, height: Int): String =
        handle.renderPlanAtPlayhead(width.toDouble(), height.toDouble())

    actual fun validateRenderPlanAtPlayhead(width: Int, height: Int): String =
        handle.validateRenderPlanAtPlayhead(width.toDouble(), height.toDouble())

    actual fun durationUs(): Long = handle.durationUs().toLong()

    actual fun predictedSpeedCurveDurationUs(clipId: String, keyframesJson: String): Long =
        handle.predictedSpeedCurveDurationUs(clipId, keyframesJson).toLong()

    actual companion object {
        @OptIn(ExperimentalEncodingApi::class)
        fun registerFile(path: String, bytes: ByteArray, extension: String?) {
            val encoded = Base64.encode(bytes)
            val ok = wasmRegisterFile(path, encoded, extension)
            if (!ok) {
                error("Failed to register wasm file: $path")
            }
        }

        fun unregisterFile(path: String) {
            runCatching { wasmUnregisterFile(path) }
        }

        fun mediaBlobUrl(path: String): String = wasmMediaBlobUrl(path)

        fun revokeBlobUrl(url: String) {
            wasmRevokeBlobUrl(url)
        }

        actual fun fromJson(json: String): RustCoreSession =
            RustCoreSession(WasmEditorHandle.fromJson(json))

        actual fun probeAudio(path: String): String = wasmProbeAudio(path)

        actual fun extractWaveform(path: String, buckets: Int): String =
            wasmExtractWaveform(path, buckets.toDouble())

        @Serializable
        private data class WasmBeatTrackPayload(
            val onsetsMs: List<Long> = emptyList(),
            val windowEnergy: List<Float> = emptyList(),
            val windowMs: Int = 20,
        )

        actual fun detectBeats(path: String): BeatTrack {
            return try {
                val payload = wasmBridgeJson.decodeFromString<WasmBeatTrackPayload>(
                    wasmDetectBeats(path),
                )
                BeatTrack(
                    onsetsMs = payload.onsetsMs,
                    windowEnergy = payload.windowEnergy,
                    windowMs = payload.windowMs,
                )
            } catch (_: SerializationException) {
                BeatTrack()
            }
        }

        actual fun probeVideo(path: String): VideoInfo {
            val payload = try {
                wasmBridgeJson.decodeFromString<WasmVideoProbePayload>(wasmProbeVideo(path))
            } catch (_: SerializationException) {
                return VideoInfo(
                    durationMs = 0L,
                    width = 0,
                    height = 0,
                    frameRate = 0.0,
                    videoBitrate = 0,
                    audioChannels = 0,
                    audioSampleRate = 0,
                    audioCodecName = null,
                    videoCodecName = null,
                    hasAudio = false,
                    hasVideo = false,
                )
            }
            if (payload.durationUs == 0L && payload.width > 0) {
                Napier.w("probeVideo returned 0 duration for valid-dimension file: $path (codec=${payload.videoCodec})")
            }
            return VideoInfo(
                durationMs = payload.durationUs / 1000L,
                width = payload.width,
                height = payload.height,
                frameRate = payload.frameRate,
                videoBitrate = payload.videoBitrate,
                audioChannels = payload.audioChannels,
                audioSampleRate = payload.audioSampleRate,
                audioCodecName = null,
                videoCodecName = payload.videoCodec,
                hasAudio = payload.hasAudio,
                hasVideo = payload.width > 0 && payload.height > 0,
                videoDecoderAvailable = payload.videoDecoderAvailable,
                hardwareAccelerationRequired = payload.hardwareAccelerationRequired,
            )
        }

        @OptIn(ExperimentalEncodingApi::class)
        actual fun applyMasks(rgba: ByteArray, width: Int, height: Int, masksJson: String): ByteArray {
            val masked = wasmApplyMasks(
                Base64.encode(rgba),
                width.toDouble(),
                height.toDouble(),
                masksJson,
            )
            return decodeBase64ToBytes(masked)
        }

        actual suspend fun extractThumbnail(path: String, timestampUs: Long, hardwareAcceleration: Boolean, width: Int, height: Int): ImageData {
            val payload = try {
                wasmBridgeJson.decodeFromString<WasmFramePayload>(
                    wasmExtractThumbnail(path, timestampUs.toDouble(), hardwareAcceleration, width.toDouble(), height.toDouble()).await<JsAny?>()?.toString() ?: ""
                )
            } catch (_: SerializationException) {
                return ImageData.create(1, 1, byteArrayOf(0, 0, 0, 0xFF.toByte()))
            }
            return payload.toImageData()
        }

        actual suspend fun extractThumbnails(path: String, count: Int, durationUs: Long, hardwareAcceleration: Boolean, width: Int, height: Int): List<ImageData> {
            val payload = try {
                wasmBridgeJson.decodeFromString<List<WasmFramePayload>>(
                    wasmExtractThumbnails(path, count.toDouble(), durationUs.toDouble(), hardwareAcceleration, width.toDouble(), height.toDouble()).await<JsAny?>()?.toString() ?: ""
                )
            } catch (_: SerializationException) {
                return emptyList()
            }
            return payload.map { it.toImageData() }
        }

        actual fun exportProjectJson(projectJson: String, outputPath: String): Boolean =
            wasmExportProjectJson(projectJson, outputPath)

        internal fun exportProjectBlob(projectJson: String, outputPath: String): WasmExportPayload {
            return wasmBridgeJson.decodeFromString(wasmExportProjectBlob(projectJson, outputPath))
        }

        actual fun cancelExport() {
            wasmCancelExport()
        }

        actual fun exportPreviewFrame(): ImageData? {
            val json = wasmExportPreviewFrame()
            if (json.trim() == "null" || json.isBlank()) return null
            return try {
                val payload = wasmBridgeJson.decodeFromString<WasmFramePayload>(json)
                payload.toImageData()
            } catch (_: Exception) {
                null
            }
        }

        actual fun clearExportPreview() {
            wasmClearExportPreview()
        }

        actual fun exportProgress(): UInt = wasmExportProgress().toUInt()

        actual fun wasExportHardwareAccelerated(): Boolean =
            wasmWasExportHardwareAccelerated()

        actual fun subtitleTextAt(path: String, timestampUs: Long): String? =
            wasmSubtitleTextAt(path, timestampUs.toDouble())
    }
}

actual val isWebCodecsHardwareAccelerated: Boolean = wasmIsWebCodecsHardwareAccelerated()

actual val supportedHwCodecs: List<String> = wasmGetSupportedHwCodecs().toList().map { it.toString() }

@JsFun("""
() => {
    if (typeof VideoDecoder === 'undefined') return false;
    try {
        var decoder = new VideoDecoder({ error: function() {}, output: function() {} });
        decoder.configure({ codec: 'video/avc', width: 64, height: 64, hardwareAcceleration: 'prefer-hardware' });
        decoder.close();
        return true;
    } catch(e) {
        return false;
    }
}
""")
private external fun wasmIsWebCodecsHardwareAccelerated(): Boolean

@JsFun("""
() => {
    if (typeof VideoDecoder === 'undefined') return [];
    var codecs = [];
    var tests = ['video/avc', 'video/hevc', 'video/vp8', 'video/vp9', 'video/av01'];
    for (var i = 0; i < tests.length; i++) {
        try {
            var decoder = new VideoDecoder({
                error: function() {},
                output: function() {}
            });
            decoder.configure({ codec: tests[i], width: 64, height: 64, hardwareAcceleration: 'prefer-hardware' });
            decoder.close();
            codecs.push(tests[i]);
        } catch(e) {}
    }
    return codecs;
}
""")
private external fun wasmGetSupportedHwCodecs(): JsArray<JsString>

@JsName("unregisterFile")
private external fun wasmUnregisterFile(path: String): Unit
