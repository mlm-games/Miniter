package org.mlm.miniter.ui.components.toolbar

import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import org.mlm.miniter.editor.model.RustTrackKind
import org.mlm.miniter.editor.model.RustTrackSnapshot

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AudioMixerSheet(
    sheetState: SheetState,
    tracks: List<RustTrackSnapshot>,
    onDismiss: () -> Unit,
    onGainChange: (trackId: String, gain: Float) -> Unit,
    onToggleMute: (trackId: String) -> Unit,
    onToggleSolo: (trackId: String) -> Unit,
) {
    val audioTracks = tracks.filter { it.kind == RustTrackKind.Audio }

    ModalBottomSheet(onDismissRequest = onDismiss, sheetState = sheetState) {
        Column(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            Text(
                "Audio Mixer",
                style = MaterialTheme.typography.titleMedium,
                color = MaterialTheme.colorScheme.onSurface,
            )
            if (audioTracks.isEmpty()) {
                Text(
                    "No audio tracks",
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(vertical = 12.dp),
                )
            }
            audioTracks.forEachIndexed { index, track ->
                var gain by remember(track.id, track.gain) { mutableFloatStateOf(track.gain) }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        "A${index + 1}",
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurface,
                        modifier = Modifier.width(28.dp),
                    )
                    Slider(
                        value = gain,
                        onValueChange = { gain = it },
                        onValueChangeFinished = { onGainChange(track.id, gain) },
                        valueRange = 0f..2f,
                        modifier = Modifier.weight(1f),
                    )
                    Text(
                        "${(gain * 100).roundToInt()}%",
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.width(40.dp),
                    )
                    FilterChip(
                        selected = track.muted,
                        onClick = { onToggleMute(track.id) },
                        label = { Text("M") },
                    )
                    FilterChip(
                        selected = track.solo,
                        onClick = { onToggleSolo(track.id) },
                        label = { Text("S") },
                    )
                }
            }
            Spacer(Modifier.height(16.dp))
        }
    }
}
