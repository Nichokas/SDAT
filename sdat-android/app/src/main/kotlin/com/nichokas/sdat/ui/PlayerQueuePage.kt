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
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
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
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.customActions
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

@Composable
internal fun QueuePage(playback: Playback) {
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
    val listPadding = PaddingValues(start = 20.dp, end = 12.dp, bottom = 24.dp)
    val direction = LocalLayoutDirection.current
    val reorder = remember(listState) { ReorderState(listState) }
    Column(Modifier.fillMaxSize()) {
        Box(Modifier.padding(start = 20.dp, end = 12.dp)) { QueueHeader(playback) }
        Box(Modifier.weight(1f).fillMaxWidth().clipToBounds()) {
            LazyColumn(
                Modifier.fillMaxSize().reorder(reorder, sections, listPadding.calculateEndPadding(direction), direction),
                state = listState,
                contentPadding = listPadding,
            ) {
                playback.track?.let { t ->
                    header("Now Playing")
                    item(key = "now") {
                        TrackRow(t, Modifier.fillMaxWidth().padding(end = 8.dp).clip(RoundedCornerShape(20.dp)).background(SdatTheme.colors.fill).padding(start = 10.dp, top = 10.dp, end = 16.dp, bottom = 10.dp), coverSize = 56.dp)
                    }
                }
                if (guest) {
                    // Guests follow the host's queue; the header opens the session sheet.
                    item(key = "live header") {
                        Row(
                            Modifier.padding(top = 20.dp, bottom = 4.dp).clickable(role = Role.Button) { Live.showSheet = true },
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
                if (user.slice.tracks.isNotEmpty()) {
                    header("Next in Queue")
                    queueRows(user.reorder, reorder, playback::jumpToUser) { playback.removeQueueTrack(user.slice, it) }
                }
                header(playback.source?.let { "Playing from $it" } ?: "Up Next")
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
private fun QueueHeader(playback: Playback) {
    val colors = SdatTheme.colors
    Column(Modifier.fillMaxWidth().padding(end = 8.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Box(Modifier.fillMaxWidth().heightIn(min = 44.dp), contentAlignment = Alignment.Center) {
            Text("Queue", style = SdatType.headline, color = colors.content)
            LiveButton(24.dp, if (Live.active) colors.accent else colors.secondaryContent, Modifier.align(Alignment.CenterEnd))
        }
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

private fun LazyListScope.header(title: String) {
    item(key = "header $title") {
        Text(title, style = SdatType.subheadline, fontWeight = FontWeight.SemiBold, color = SdatTheme.colors.secondaryContent, modifier = Modifier.padding(top = 20.dp, bottom = 4.dp))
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
