package com.nichokas.sdat.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyListLayoutInfo
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import com.nichokas.sdat.ui.kit.SdatTheme
import kotlin.math.abs
import uniffi.tonearm_ffi.Track

internal val ReorderHandleWidth = 44.dp

/** Track rows that can be dragged among themselves; [keys] are their keys in the list. */
class ReorderRows(
    val tracks: List<Track>,
    val keys: List<String>,
    private val movable: (Track) -> Boolean = { true },
    val move: (from: Int, to: Int) -> Boolean,
) {
    private val offsets = keys.withIndex().associate { it.value to it.index }

    fun offset(key: Any): Int? = (key as? String)?.let(offsets::get)

    fun canMove(i: Int) = keys.size > 1 && movable(tracks[i])

    /** What a drag does, for screen readers. */
    fun accessibilityActions(i: Int): List<CustomAccessibilityAction> = if (!canMove(i)) emptyList() else buildList {
        if (i > 0) add(CustomAccessibilityAction("Move up") { move(i, i - 1) })
        if (i < keys.lastIndex) add(CustomAccessibilityAction("Move down") { move(i, i + 1) })
    }
}

/** A list whose rows can be dragged. The drag is only read while drawing, so a moving finger recomposes nothing. */
internal class ReorderState(val list: LazyListState) {
    var drag by mutableStateOf<RowDrag?>(null)
}

internal class RowDrag(val rows: ReorderRows, val from: Int, val height: Int, start: Float, list: LazyListState) {
    var center by mutableFloatStateOf(start)

    val destination by derivedStateOf {
        list.layoutInfo.visibleItemsInfo
            .filter { rows.offset(it.key) != null }
            .minByOrNull { abs(center - (it.offset + it.size / 2f)) }
            ?.let { rows.offset(it.key) }
    }

    fun scrollSpeed(layout: LazyListLayoutInfo, edge: Float, topInset: Float): Float {
        val visible = layout.visibleItemsInfo
        val start = layout.viewportStartOffset + topInset
        val top = (start + edge - center) / edge
        val bottom = (center - (layout.viewportEndOffset - edge)) / edge
        val first = visible.firstOrNull { it.key == rows.keys.first() }
        val last = visible.firstOrNull { it.key == rows.keys.last() }
        return when {
            top > 0f && (first == null || first.offset < start) -> -top.coerceAtMost(1f) * edge * 14f
            bottom > 0f && (last == null || last.offset + last.size > layout.viewportEndOffset) -> bottom.coerceAtMost(1f) * edge * 14f
            else -> 0f
        }
    }
}

/** On the list: drags the rows of [sections] by their handles, which end [handleInset] before its edge. */
internal fun Modifier.reorder(state: ReorderState, sections: List<ReorderRows>, handleInset: Dp, direction: LayoutDirection): Modifier =
    if (sections.isEmpty()) this else pointerInput(state, sections, handleInset, direction) {
        val end = handleInset.toPx()
        val handle = ReorderHandleWidth.toPx()
        awaitEachGesture {
            val down = awaitFirstDown(pass = PointerEventPass.Initial)
            val distanceFromEnd = if (direction == LayoutDirection.Ltr) size.width - down.position.x else down.position.x
            if (distanceFromEnd < end || distanceFromEnd > end + handle) return@awaitEachGesture
            val layout = state.list.layoutInfo
            val y = down.position.y + layout.viewportStartOffset
            val row = layout.visibleItemsInfo.firstOrNull { y >= it.offset && y < it.offset + it.size } ?: return@awaitEachGesture
            val rows = sections.firstOrNull { it.offset(row.key) != null } ?: return@awaitEachGesture
            val from = rows.offset(row.key)?.takeIf(rows::canMove) ?: return@awaitEachGesture
            val rowCenter = row.offset + row.size / 2f
            var active: RowDrag? = null
            try {
                // The list's own scroll detector would claim vertical slop on Main.
                while (true) {
                    val change = awaitPointerEvent(PointerEventPass.Initial).changes.firstOrNull { it.id == down.id } ?: break
                    if (change.isConsumed) break
                    val delta = change.position - down.position
                    val started = active
                    if (started != null) {
                        change.consume()
                        if (!change.pressed) {
                            started.destination?.let { to ->
                                // Or the list would follow its first visible row to where it was dropped.
                                if (rows.move(from, to)) state.list.requestScrollToItem(state.list.firstVisibleItemIndex, state.list.firstVisibleItemScrollOffset)
                            }
                            break
                        }
                        started.center = (rowCenter + delta.y).coerceIn(
                            layout.viewportStartOffset.toFloat(),
                            layout.viewportEndOffset.toFloat(),
                        )
                    } else {
                        if (!change.pressed || abs(delta.x) > viewConfiguration.touchSlop && abs(delta.x) >= abs(delta.y)) break
                        if (abs(delta.y) > viewConfiguration.touchSlop) {
                            change.consume()
                            active = RowDrag(rows, from, row.size, rowCenter + delta.y, state.list)
                            state.drag = active
                        }
                    }
                }
            } finally {
                if (active != null) state.drag = null
            }
        }
    }

/** On row [i] of [rows]: hides it while it is dragged, and makes room where it would be dropped. */
internal fun Modifier.reorderRow(state: ReorderState, rows: ReorderRows, i: Int) = graphicsLayer {
    val active = state.drag?.takeIf { it.rows === rows }
    alpha = if (active?.from == i) 0f else 1f
    val destination = active?.destination
    translationY = if (active == null || destination == null) 0f else when (i) {
        in (active.from + 1)..destination -> -active.height.toFloat()
        in destination until active.from -> active.height.toFloat()
        else -> 0f
    }
}

/** Over the list, from its top: the dragged row under the finger. Scrolls the list while the row is at an edge, the upper one [topInset] into the list. */
@Composable
internal fun ReorderOverlay(state: ReorderState, modifier: Modifier = Modifier, topInset: Dp = 0.dp, row: @Composable RowScope.(Track) -> Unit) {
    val density = LocalDensity.current
    val edge = with(density) { 56.dp.toPx() }
    val inset = with(density) { topInset.toPx() }
    val active = state.drag ?: return
    LaunchedEffect(active, inset) {
        var previousFrame = withFrameNanos { it }
        while (true) {
            val frame = withFrameNanos { it }
            val seconds = (frame - previousFrame).coerceAtMost(50_000_000L) / 1_000_000_000f
            previousFrame = frame
            val speed = active.scrollSpeed(state.list.layoutInfo, edge, inset)
            if (speed != 0f) state.list.scrollBy(speed * seconds)
        }
    }
    Row(
        modifier.fillMaxWidth()
            .graphicsLayer { translationY = active.center - active.height / 2f - state.list.layoutInfo.viewportStartOffset }
            .background(SdatTheme.colors.elevatedBackground).clearAndSetSemantics {},
        verticalAlignment = Alignment.CenterVertically,
    ) {
        row(active.rows.tracks[active.from])
    }
}

/** Where [Modifier.reorder] takes hold of a row. */
@Composable
internal fun ReorderHandle() {
    Box(Modifier.size(ReorderHandleWidth), contentAlignment = Alignment.Center) {
        Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
            repeat(2) {
                Spacer(Modifier.size(16.dp, 2.dp).background(SdatTheme.colors.secondaryContent, RoundedCornerShape(1.dp)))
            }
        }
    }
}

/** Row keys that survive a removal above them: a track's id and which occurrence of it this is. */
internal fun occurrenceKeys(ids: List<String>): List<String> {
    val seen = HashMap<String, Int>()
    return ids.map { id ->
        val n = seen[id] ?: 0
        seen[id] = n + 1
        "$id#$n"
    }
}
