package com.nichokas.sdat.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.awaitHorizontalTouchSlopOrCancellation
import androidx.compose.foundation.gestures.horizontalDrag
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.absoluteOffset
import androidx.compose.foundation.layout.calculateEndPadding
import androidx.compose.foundation.layout.calculateStartPadding
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import com.nichokas.sdat.core.Live
import com.nichokas.sdat.core.Playback
import com.nichokas.sdat.core.QueueSlice
import com.nichokas.sdat.core.Repeat
import com.nichokas.sdat.core.displayTitle
import com.nichokas.sdat.ui.kit.SdatTheme
import com.nichokas.sdat.ui.kit.SdatType
import com.nichokas.sdat.ui.kit.capsule
import kotlin.math.abs
import kotlin.math.roundToInt
import uniffi.tonearm_ffi.Track

/** What plays next. The playing track is not in it: the player's title row under the pane is that. */
@Composable
internal fun QueuePane(playback: Playback, modifier: Modifier = Modifier) {
    val guest = Live.isGuest
    val user = rememberQueueRows("user", playback.userQueueSlice, playback)
    val upcoming = rememberQueueRows("base", playback.upcomingQueueSlice, playback)
    val shared = Live.upNext
    val editShared = guest && Live.canEditShownQueue
    val sharedRows = remember(shared) {
        ReorderRows(shared.map { it.track }, shared.map { "live ${it.id}" }) { from, to -> Live.userMoveShared(shared, from, to) }
    }
    val sections = remember(guest, editShared, user, upcoming, sharedRows) {
        when {
            editShared -> listOf(sharedRows)
            guest -> emptyList()
            else -> listOf(user.reorder, upcoming.reorder)
        }
    }
    val listState = rememberLazyListState()
    val listPadding = PaddingValues(start = 24.dp, end = 10.dp, bottom = 24.dp)
    val direction = LocalLayoutDirection.current
    val reorder = remember(listState) { ReorderState(listState) }
    val sheet = SdatTheme.colors.sheet
    Column(modifier) {
        QueueHeader(playback, Modifier.padding(horizontal = 24.dp))
        Box(
            Modifier.weight(1f).fillMaxWidth().clipToBounds().drawWithContent {
                drawContent()
                // Rows fade into the sheet instead of ending in a hard line above the title.
                val fade = 28.dp.toPx()
                drawRect(Brush.verticalGradient(listOf(sheet.copy(alpha = 0f), sheet), size.height - fade, size.height), Offset(0f, size.height - fade))
            },
        ) {
            LazyColumn(
                Modifier.fillMaxSize().reorder(reorder, sections, listPadding.calculateEndPadding(direction), direction),
                state = listState,
                contentPadding = listPadding,
            ) {
                if (guest) {
                    // Guests follow the host's queue; the header opens the session sheet.
                    item(key = "live header") {
                        Row(
                            Modifier.padding(vertical = 4.dp).clickable(role = Role.Button) { Live.showSheet = true },
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            SdatIcon("dot.radiowaves.left.and.right", null, size = 18.dp, tint = SdatTheme.colors.accent)
                            Text("Playing from Listen Together", style = SdatType.headline, color = SdatTheme.colors.content)
                        }
                    }

                    if (editShared) {
                        queueRows(sharedRows, reorder, onTap = {}) { Live.userRemoveShared(shared[it]) }
                        return@LazyColumn
                    }
                    items(shared, key = { "live ${it.id}" }) { row ->
                        TrackMenuRow(row.track, onClick = {}, Modifier.animateItem().background(SdatTheme.colors.sheet)) {
                            TrackRow(row.track, Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 6.dp))
                        }
                    }
                    return@LazyColumn
                }
                val added = user.slice.tracks.isNotEmpty()
                val more = upcoming.slice.tracks.isNotEmpty()
                if (added) {
                    header("Next in Queue", Modifier.padding(top = 4.dp, bottom = 4.dp))
                    queueRows(user.reorder, reorder, playback::jumpToUser) { playback.removeQueueTrack(user.slice, it) }
                    // On its own the rest needs no name: the player's header already says where it plays from.
                    if (more) header(playback.source?.let { "Playing from $it" } ?: "Up Next", Modifier.padding(top = 20.dp, bottom = 4.dp))
                }
                if (!added && !more) {
                    item(key = "empty") { Text("Nothing up next", Modifier.padding(vertical = 8.dp), style = SdatType.body, color = SdatTheme.colors.secondaryContent) }
                }
                queueRows(upcoming.reorder, reorder, playback::jumpToUpNext) { playback.removeQueueTrack(upcoming.slice, it) }
            }
            ReorderOverlay(
                reorder,
                Modifier.padding(start = listPadding.calculateStartPadding(direction), end = listPadding.calculateEndPadding(direction)),
            ) { track ->
                TrackRow(track, Modifier.weight(1f).padding(vertical = 6.dp))
                Spacer(Modifier.size(ReorderHandleWidth))
                ReorderHandle()
            }
        }
    }
}

private class QueueRows(val slice: QueueSlice<Track>, val reorder: ReorderRows)

@Composable
private fun rememberQueueRows(section: String, slice: QueueSlice<Track>, playback: Playback) = remember(section, slice, playback) {
    val keys = occurrenceKeys(slice.tracks.map { it.id }).map { "$section $it" }
    QueueRows(slice, ReorderRows(slice.tracks, keys) { from, to -> playback.moveQueueTrack(slice, from, to) })
}

@Composable
private fun QueueHeader(playback: Playback, modifier: Modifier) {
    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Text("Queue", Modifier.semantics { heading() }, style = SdatType.title3, fontWeight = FontWeight.SemiBold)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            QueueToggle("shuffle", "Shuffle", playback.shuffle, if (playback.shuffle) "On" else "Off", Modifier.weight(1f)) {
                playback.setShuffle(!playback.shuffle)
            }
            val repeat = playback.repeat
            QueueToggle(
                if (repeat == Repeat.One) "repeat.1" else "repeat",
                if (repeat == Repeat.One) "Repeat One" else "Repeat",
                repeat != Repeat.Off,
                when (repeat) { Repeat.Off -> "Off"; Repeat.All -> "All"; Repeat.One -> "One" },
                Modifier.weight(1f),
                playback::cycleRepeat,
            )
        }
    }
}

/** A labelled capsule, in the accent while [on]; [state] is what a screen reader adds to the label. */
@Composable
private fun QueueToggle(symbol: String, label: String, on: Boolean, state: String, modifier: Modifier, onClick: () -> Unit) {
    val colors = SdatTheme.colors
    val content = if (on) colors.onAccent else colors.content
    Row(
        modifier.height(48.dp).clip(capsule).background(if (on) colors.accent else colors.fill)
            .clickable(role = Role.Button, onClick = onClick).semantics { selected = on; stateDescription = state },
        horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        SdatIcon(symbol, null, size = 20.dp, tint = content)
        Text(label, style = SdatType.subheadline, fontWeight = FontWeight.SemiBold, color = content, maxLines = 1)
    }
}

private fun LazyListScope.header(title: String, modifier: Modifier) {
    item(key = "header $title") {
        Text(title, modifier, style = SdatType.subheadline, fontWeight = FontWeight.SemiBold, color = SdatTheme.colors.secondaryContent)
    }
}

/** Rows that can be dragged by their handle and removed by a swipe or their minus button. */
private fun LazyListScope.queueRows(
    rows: ReorderRows,
    reorder: ReorderState,
    onTap: (Int) -> Unit,
    remove: (Int) -> Boolean,
) {
    itemsIndexed(rows.tracks, key = { i, _ -> rows.keys[i] }) { i, track ->
        val action = "Remove ${track.displayTitle}"
        val rtl = LocalLayoutDirection.current == LayoutDirection.Rtl
        val towardsStart = if (rtl) 1 else -1
        var distance by remember(rows, i) { mutableFloatStateOf(0f) }
        Box(
            Modifier.animateItem().reorderRow(reorder, rows, i).pointerInput(rows, i, rtl) {
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    try {
                        val start = awaitHorizontalTouchSlopOrCancellation(down.id) { change, overSlop ->
                            val delta = change.position - down.position
                            if (overSlop * towardsStart > 0f && abs(delta.x) > abs(delta.y)) {
                                change.consume()
                                distance = (overSlop * towardsStart).coerceAtMost(size.width.toFloat())
                            }
                        } ?: return@awaitEachGesture
                        val ended = horizontalDrag(start.id) { change ->
                            distance = (distance + change.positionChange().x * towardsStart).coerceIn(0f, size.width.toFloat())
                            change.consume()
                        }
                        if (ended && distance >= size.width * 0.35f) remove(i)
                    } finally {
                        distance = 0f
                    }
                }
            },
        ) {
            if (distance > 0f) {
                val revealedWidth = with(LocalDensity.current) { distance.roundToInt().toDp() }
                Box(Modifier.matchParentSize()) {
                    Box(
                        Modifier.align(Alignment.CenterEnd).fillMaxHeight().width(revealedWidth)
                            .background(SdatTheme.colors.destructive).clipToBounds(),
                        contentAlignment = Alignment.Center,
                    ) {
                        if (revealedWidth >= 36.dp) SdatIcon("trash", null, size = 20.dp, tint = SdatTheme.colors.onDestructive)
                    }
                }
            }
            Box(Modifier.fillMaxWidth().clipToBounds()) {
                Row(Modifier.fillMaxWidth().absoluteOffset { IntOffset(towardsStart * distance.roundToInt(), 0) }.background(SdatTheme.colors.sheet), verticalAlignment = Alignment.CenterVertically) {
                    TrackMenuRow(
                        track,
                        onClick = { onTap(i) },
                        Modifier.weight(1f).semantics {
                            customActions = listOf(CustomAccessibilityAction(action) { remove(i) }) + rows.accessibilityActions(i)
                        },
                    ) { TrackRow(track, Modifier.padding(vertical = 6.dp)) }
                    IconTap("minus.circle", action, 20.dp, tint = SdatTheme.colors.tertiaryContent) { remove(i) }
                    if (rows.canMove(i)) ReorderHandle()
                }
            }
        }
    }
}
