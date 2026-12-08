package org.mlm.miniter.ui.components.toolbar

import androidx.compose.animation.*
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import io.github.mlmgames.settings.core.annotations.SettingPlatform

@Composable
fun ActionBar(
    hasSelection: Boolean,
    selectedCount: Int = 0,
    zoomLevel: Float,
    onZoomIn: () -> Unit,
    onZoomOut: () -> Unit,
    onAddText: () -> Unit,
    onAddAdjustment: () -> Unit,
    onSplit: () -> Unit,
    onDuplicate: () -> Unit,
    onCopy: () -> Unit = {},
    onCut: () -> Unit = {},
    onPaste: () -> Unit = {},
    canPaste: Boolean = false,
    onDelete: () -> Unit,
    onDeselect: () -> Unit,
    onSelectAll: () -> Unit = {},
    onProperties: () -> Unit,
    onDetectScenes: () -> Unit = {},
    detectScenesRunning: Boolean = false,
    autoKeyframeEnabled: Boolean = false,
    onToggleAutoKeyframe: () -> Unit = {},
    markersCount: Int = 0,
    markersPanelOpen: Boolean = false,
    onToggleMarkersPanel: () -> Unit = {},
    snapEnabled: Boolean = true,
    onToggleSnap: () -> Unit = {},
    onOpenMixer: () -> Unit = {},
) {
    Surface(
        color = MaterialTheme.colorScheme.surfaceContainerLow,
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState())
                .padding(horizontal = 8.dp, vertical = 4.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (selectedCount > 1) {
                SelectionCountBadge(selectedCount)
            }
            AnimatedContent(
                targetState = hasSelection,
                transitionSpec = {
                    fadeIn() + slideInVertically { it / 2 } togetherWith
                            fadeOut() + slideOutVertically { -it / 2 }
                },
                label = "action_bar_mode",
            ) { clipSelected ->
                Row(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (clipSelected) {
                        ActionChip(
                            icon = Icons.Default.ContentCut,
                            label = "Split",
                            onClick = onSplit,
                        )
                        ActionChip(
                            icon = Icons.Default.ControlPointDuplicate,
                            label = "Duplicate",
                            onClick = onDuplicate,
                        )
                        ActionChip(
                            icon = Icons.Default.ContentCopy,
                            label = "Copy",
                            onClick = onCopy,
                        )
                        ActionChip(
                            icon = Icons.Default.ContentCut,
                            label = "Cut",
                            onClick = onCut,
                        )
                        ActionChip(
                            icon = Icons.Default.ContentPaste,
                            label = "Paste",
                            onClick = onPaste,
                            enabled = canPaste,
                        )
                        ActionChip(
                            icon = Icons.Default.Delete,
                            label = "Delete",
                            onClick = onDelete,
                            isDestructive = true,
                        )
                        ActionChip(
                            icon = Icons.Default.Settings,
                            label = "Properties",
                            onClick = onProperties,
                        )
                        ActionChip(
                            icon = Icons.Default.Close,
                            label = "Deselect",
                            onClick = onDeselect,
                        )
                        ActionChip(
                            icon = Icons.Default.BurstMode,
                            label = "Detect scenes",
                            onClick = onDetectScenes,
                            enabled = !detectScenesRunning,
                        )
                        AutoKeyframeChip(
                            enabled = autoKeyframeEnabled,
                            onClick = onToggleAutoKeyframe,
                        )
                    } else {
                        ActionChip(
                            icon = Icons.Default.SelectAll,
                            label = "Select all",
                            onClick = onSelectAll,
                        )
                        ActionChip(
                            icon = Icons.Default.TextFields,
                            label = "Text",
                            onClick = onAddText,
                        )
                        ActionChip(
                            icon = Icons.Default.ContentPaste,
                            label = "Paste",
                            onClick = onPaste,
                            enabled = canPaste,
                        )

                        ActionChip(
                            icon = Icons.Default.ZoomOut,
                            label = "",
                            onClick = onZoomOut,
                        )
                        Text(
                            "${(zoomLevel * 100).toInt()}%",
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        ActionChip(
                            icon = Icons.Default.ZoomIn,
                            label = "",
                            onClick = onZoomIn,
                        )
                        ActionChip(
                            icon = Icons.Default.Layers,
                            label = "Adjust",
                            onClick = onAddAdjustment,
                        )
                    }
                }
            }

            ActionChip(
                icon = Icons.Default.Bookmarks,
                label = if (markersCount > 0) "Markers ($markersCount)" else "Markers",
                onClick = onToggleMarkersPanel,
                highlighted = markersPanelOpen,
            )
            ActionChip(
                icon = Icons.Default.Straighten,
                label = "Snap",
                onClick = onToggleSnap,
                highlighted = snapEnabled,
            )
            ActionChip(
                icon = Icons.Default.GraphicEq,
                label = "Mixer",
                onClick = onOpenMixer,
            )
        }
    }
}

@Composable
private fun SelectionCountBadge(count: Int) {
    Surface(
        shape = RoundedCornerShape(6.dp),
        color = MaterialTheme.colorScheme.secondaryContainer,
    ) {
        Text(
            "$count clips selected",
            style = MaterialTheme.typography.labelSmall,
            color = MaterialTheme.colorScheme.onSecondaryContainer,
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 6.dp),
        )
    }
}

@Composable
private fun AutoKeyframeChip(
    enabled: Boolean,
    onClick: () -> Unit,
) {
    val containerColor = if (enabled) {
        MaterialTheme.colorScheme.primaryContainer
    } else {
        MaterialTheme.colorScheme.surfaceContainerHigh
    }
    val contentColor = if (enabled) {
        MaterialTheme.colorScheme.onPrimaryContainer
    } else {
        MaterialTheme.colorScheme.onSurfaceVariant
    }
    val border = if (enabled) {
        androidx.compose.foundation.BorderStroke(1.dp, MaterialTheme.colorScheme.primary)
    } else {
        null
    }
    AssistChip(
        onClick = onClick,
        label = {
            Text("Auto KF", style = MaterialTheme.typography.labelSmall)
        },
        leadingIcon = {
            Icon(
                Icons.Default.Keyboard,
                "Auto keyframe",
                Modifier.size(16.dp),
                tint = contentColor,
            )
        },
        colors = AssistChipDefaults.assistChipColors(
            containerColor = containerColor,
            labelColor = contentColor,
            leadingIconContentColor = contentColor,
        ),
        border = border,
        modifier = Modifier.height(32.dp),
    )
}

@Composable
private fun ActionChip(
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    label: String,
    onClick: () -> Unit,
    isDestructive: Boolean = false,
    enabled: Boolean = true,
    highlighted: Boolean = false,
) {
    val colors = if (isDestructive) {
        AssistChipDefaults.assistChipColors(
            labelColor = MaterialTheme.colorScheme.error,
            leadingIconContentColor = MaterialTheme.colorScheme.error,
        )
    } else if (highlighted) {
        AssistChipDefaults.assistChipColors(
            containerColor = MaterialTheme.colorScheme.primaryContainer,
            labelColor = MaterialTheme.colorScheme.onPrimaryContainer,
            leadingIconContentColor = MaterialTheme.colorScheme.onPrimaryContainer,
        )
    } else {
        AssistChipDefaults.assistChipColors()
    }

    AssistChip(
        onClick = onClick,
        enabled = enabled,
        label = {
            if (label.isNotEmpty()) {
                Text(label, style = MaterialTheme.typography.labelSmall)
            }
        },
        leadingIcon = {
            Icon(icon, label, Modifier.size(16.dp))
        },
        colors = colors,
        modifier = Modifier.height(32.dp),
    )
}
