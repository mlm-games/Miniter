package org.mlm.miniter.ui.components.toolbar

import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.Redo
import androidx.compose.material.icons.automirrored.filled.Undo
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import miniter.shared.generated.resources.Res
import miniter.shared.generated.resources.common_back
import miniter.shared.generated.resources.common_export
import miniter.shared.generated.resources.common_more
import miniter.shared.generated.resources.common_redo
import miniter.shared.generated.resources.common_save
import miniter.shared.generated.resources.common_undo
import org.jetbrains.compose.resources.stringResource
import androidx.compose.ui.unit.dp
import org.mlm.miniter.rust.UndoHistoryEntry

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun CompactTopBar(
    projectName: String,
    isDirty: Boolean,
    canUndo: Boolean,
    canRedo: Boolean,
    historyEntries: List<UndoHistoryEntry>,
    historyOpen: Boolean,
    onToggleHistory: () -> Unit,
    onDismissHistory: () -> Unit,
    onJumpToHistory: (Int) -> Unit,
    onBack: () -> Unit,
    onSave: () -> Unit,
    onUndo: () -> Unit,
    onRedo: () -> Unit,
    onExport: () -> Unit,
    onImport: () -> Unit,
    onImportSubtitles: () -> Unit,
    undoLabel: String? = null,
    redoLabel: String? = null,
    onSaveAs: (() -> Unit)? = null,
    onSelectAll: (() -> Unit)? = null,
    onDeselectClip: (() -> Unit)? = null,
    onSplitClip: (() -> Unit)? = null,
    onDuplicateClip: (() -> Unit)? = null,
    onDeleteClip: (() -> Unit)? = null,
    hasSelection: Boolean = false,
    onToggleMarkers: (() -> Unit)? = null,
    onOpenProperties: (() -> Unit)? = null,
    onOpenMixer: (() -> Unit)? = null,
) {
    var showMenu by remember { mutableStateOf(false) }

    TopAppBar(
        title = {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    text = projectName,
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false),
                )
                if (isDirty) {
                    Spacer(Modifier.width(6.dp))
                    Icon(
                        Icons.Default.Circle,
                        contentDescription = "Unsaved changes",
                        modifier = Modifier.size(8.dp),
                        tint = MaterialTheme.colorScheme.primary,
                    )
                }
            }
        },
        navigationIcon = {
            IconButton(onClick = onBack) {
                Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = stringResource(Res.string.common_back))
            }
        },
        actions = {
            Box {
                Box(
                    modifier = Modifier
                        .minimumInteractiveComponentSize()
                        .size(40.dp)
                        .clip(CircleShape)
                        .combinedClickable(
                            enabled = canUndo || canRedo,
                            onClickLabel = undoLabel?.let { "Undo $it" } ?: stringResource(Res.string.common_undo),
                            onLongClickLabel = "Undo history",
                            onLongClick = onToggleHistory,
                            onClick = { if (canUndo) onUndo() else onToggleHistory() },
                        ),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(Icons.AutoMirrored.Filled.Undo, contentDescription = undoLabel?.let { "Undo $it" } ?: stringResource(Res.string.common_undo), modifier = Modifier.size(20.dp))
                }
                DropdownMenu(
                    expanded = historyOpen,
                    onDismissRequest = onDismissHistory,
                ) {
                    UndoHistoryPanel(
                        entries = historyEntries,
                        onJump = onJumpToHistory,
                    )
                }
            }
            IconButton(onClick = onRedo, enabled = canRedo) {
                Icon(Icons.AutoMirrored.Filled.Redo, contentDescription = redoLabel?.let { "Redo $it" } ?: stringResource(Res.string.common_redo), modifier = Modifier.size(20.dp))
            }

            Box {
                IconButton(onClick = { showMenu = true }) {
                    Icon(Icons.Default.MoreVert, contentDescription = stringResource(Res.string.common_more))
                }
                DropdownMenu(
                    expanded = showMenu,
                    onDismissRequest = { showMenu = false },
                ) {
                    DropdownMenuItem(
                        text = { Text(stringResource(Res.string.common_save)) },
                        leadingIcon = { Icon(Icons.Default.Save, null, Modifier.size(20.dp)) },
                        onClick = { onSave(); showMenu = false },
                    )
                    if (onSaveAs != null) {
                        DropdownMenuItem(
                            text = { Text("Save as") },
                            leadingIcon = { Icon(Icons.Default.SaveAs, null, Modifier.size(20.dp)) },
                            onClick = { onSaveAs.invoke(); showMenu = false },
                        )
                    }
                    DropdownMenuItem(
                        text = { Text(stringResource(Res.string.common_export)) },
                        leadingIcon = { Icon(Icons.Default.FileDownload, null, Modifier.size(20.dp)) },
                        onClick = { onExport(); showMenu = false },
                    )
                    HorizontalDivider()
                    DropdownMenuItem(
                        text = { Text(undoLabel?.let { "Undo $it" } ?: stringResource(Res.string.common_undo)) },
                        leadingIcon = { Icon(Icons.AutoMirrored.Filled.Undo, null, Modifier.size(20.dp)) },
                        enabled = canUndo,
                        onClick = { onUndo(); showMenu = false },
                    )
                    DropdownMenuItem(
                        text = { Text(redoLabel?.let { "Redo $it" } ?: stringResource(Res.string.common_redo)) },
                        leadingIcon = { Icon(Icons.AutoMirrored.Filled.Redo, null, Modifier.size(20.dp)) },
                        enabled = canRedo,
                        onClick = { onRedo(); showMenu = false },
                    )
                    if (onSelectAll != null) {
                        DropdownMenuItem(
                            text = { Text("Select all") },
                            leadingIcon = { Icon(Icons.Default.SelectAll, null, Modifier.size(20.dp)) },
                            onClick = { onSelectAll.invoke(); showMenu = false },
                        )
                    }
                    if (onDeselectClip != null) {
                        DropdownMenuItem(
                            text = { Text("Deselect") },
                            leadingIcon = { Icon(Icons.Default.Close, null, Modifier.size(20.dp)) },
                            enabled = hasSelection,
                            onClick = { onDeselectClip.invoke(); showMenu = false },
                        )
                    }
                    if (onSplitClip != null || onDuplicateClip != null || onDeleteClip != null) {
                        HorizontalDivider()
                        if (onSplitClip != null) {
                            DropdownMenuItem(
                                text = { Text("Split at playhead") },
                                leadingIcon = { Icon(Icons.Default.ContentCut, null, Modifier.size(20.dp)) },
                                enabled = hasSelection,
                                onClick = { onSplitClip.invoke(); showMenu = false },
                            )
                        }
                        if (onDuplicateClip != null) {
                            DropdownMenuItem(
                                text = { Text("Duplicate") },
                                leadingIcon = { Icon(Icons.Default.ControlPointDuplicate, null, Modifier.size(20.dp)) },
                                enabled = hasSelection,
                                onClick = { onDuplicateClip.invoke(); showMenu = false },
                            )
                        }
                        if (onDeleteClip != null) {
                            DropdownMenuItem(
                                text = { Text("Delete") },
                                leadingIcon = { Icon(Icons.Default.Delete, null, Modifier.size(20.dp)) },
                                enabled = hasSelection,
                                onClick = { onDeleteClip.invoke(); showMenu = false },
                            )
                        }
                    }
                    HorizontalDivider()
                    DropdownMenuItem(
                        text = { Text("Import to Existing Track") },
                        leadingIcon = { Icon(Icons.Default.VideoFile, null, Modifier.size(20.dp)) },
                        onClick = { onImport(); showMenu = false },
                    )
                    DropdownMenuItem(
                        text = { Text("Import Subtitles") },
                        leadingIcon = { Icon(Icons.Default.Subtitles, null, Modifier.size(20.dp)) },
                        onClick = { onImportSubtitles(); showMenu = false },
                    )
                    if (onToggleMarkers != null || onOpenProperties != null || onOpenMixer != null) {
                        HorizontalDivider()
                        if (onOpenMixer != null) {
                            DropdownMenuItem(
                                text = { Text("Audio mixer") },
                                leadingIcon = { Icon(Icons.Default.GraphicEq, null, Modifier.size(20.dp)) },
                                onClick = { onOpenMixer.invoke(); showMenu = false },
                            )
                        }
                        if (onToggleMarkers != null) {
                            DropdownMenuItem(
                                text = { Text("Markers panel") },
                                leadingIcon = { Icon(Icons.Default.Bookmarks, null, Modifier.size(20.dp)) },
                                onClick = { onToggleMarkers.invoke(); showMenu = false },
                            )
                        }
                        if (onOpenProperties != null) {
                            DropdownMenuItem(
                                text = { Text("Properties") },
                                leadingIcon = { Icon(Icons.Default.Settings, null, Modifier.size(20.dp)) },
                                enabled = hasSelection,
                                onClick = { onOpenProperties.invoke(); showMenu = false },
                            )
                        }
                    }
                }
            }
        },
        colors = TopAppBarDefaults.topAppBarColors(
            containerColor = MaterialTheme.colorScheme.surfaceContainer,
        ),
    )
}

@Composable
private fun UndoHistoryPanel(
    entries: List<UndoHistoryEntry>,
    onJump: (Int) -> Unit,
) {
    if (entries.isEmpty()) {
        Text(
            "Nothing to undo yet",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
        )
        return
    }

    val currentIndex = entries.indexOfLast { it.applied }
    val rows = entries.withIndex().toList().asReversed()

    Column {
        Text(
            "History",
            style = MaterialTheme.typography.labelMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(start = 12.dp, end = 12.dp, top = 6.dp, bottom = 2.dp),
        )
        Column(
            modifier = Modifier.width(240.dp),
        ) {
            rows.forEach { row ->
                DropdownMenuItem(
                    text = {
                        Text(
                            row.value.label.ifEmpty { "Edit" },
                            style = MaterialTheme.typography.bodyMedium,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            color = if (row.value.applied) {
                                MaterialTheme.colorScheme.onSurface
                            } else {
                                MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.6f)
                            },
                        )
                    },
                    trailingIcon = if (row.index == currentIndex) {
                        {
                            Icon(
                                Icons.Default.Check,
                                "Current position",
                                Modifier.size(16.dp),
                                tint = MaterialTheme.colorScheme.primary,
                            )
                        }
                    } else {
                        null
                    },
                    enabled = row.index != currentIndex,
                    onClick = { onJump(row.index) },
                )
            }
        }
    }
}
