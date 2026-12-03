package com.nichokas.sdat.ui

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.Text
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.dp
import com.nichokas.sdat.core.PlaylistSongs
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import uniffi.tonearm_ffi.Track

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], application = Application::class, qualifiers = "w400dp-h800dp")
class ReorderTest {
    @get:Rule val compose = createComposeRule()

    private fun song(i: Int) = Track("$i", "Song $i", "", 180u, false, true, emptyList(), null, playlistItemId = "item $i".takeIf { i != NO_ITEM_ID })

    private var songs by mutableStateOf(PlaylistSongs())
    private var listCompositions = 0
    private var rowCompositions = 0

    private fun show(count: Int) {
        songs = PlaylistSongs(List(count, ::song))
        compose.setContent {
            val list = rememberLazyListState()
            val state = remember { ReorderState(list) }
            val rows = rememberPlaylistRows(songs.shown) { from, to ->
                songs.move(from, to)?.let { songs = songs.moved(it) } != null
            }
            SideEffect { listCompositions++ }
            Box(Modifier.fillMaxSize()) {
                LazyColumn(Modifier.fillMaxSize().testTag("list").reorder(state, listOf(rows), 0.dp, LocalLayoutDirection.current), state = list) {
                    itemsIndexed(rows.tracks, key = { i, _ -> rows.keys[i] }) { i, t ->
                        SideEffect { rowCompositions++ }
                        Text(t.title, Modifier.fillMaxWidth().height(50.dp).reorderRow(state, rows, i).testTag(t.title))
                    }
                }
                ReorderOverlay(state) { Text(it.title) }
            }
        }
        compose.waitForIdle()
    }

    /** From the middle of row [from], by its handle, in small steps as a finger moves. */
    private fun drag(from: Int, toRow: Float) {
        val node = compose.onNodeWithTag("list")
        // A drag asks for every frame, so the clock would never be idle.
        compose.mainClock.autoAdvance = false
        node.performTouchInput {
            val row = 50.dp.toPx()
            down(Offset(width - 22.dp.toPx(), (from + 0.5f) * row))
            repeat(20) { moveBy(Offset(0f, (toRow - from) * row / 20)) }
        }
        compose.mainClock.advanceTimeByFrame()
        node.performTouchInput { up() }
        compose.mainClock.autoAdvance = true
        compose.waitForIdle()
    }

    private val first get() = songs.shown.take(6).map { it.id }

    @Test fun aDraggedSongLandsWhereItIsDropped() {
        show(6)
        drag(from = 0, toRow = 3f)
        assertEquals(listOf("1", "2", "3", "0", "4", "5"), first)
        drag(from = 4, toRow = 1f)
        assertEquals(listOf("1", "4", "2", "3", "0", "5"), first)
    }

    @Test fun theListStaysPutWhenItsFirstRowIsDraggedAway() {
        show(100)
        drag(from = 0, toRow = 3f)
        assertEquals(0.dp, compose.onNodeWithTag("Song 1").getUnclippedBoundsInRoot().top)
    }

    @Test fun aSongWithoutAnItemIdHasNoHandleToDragItBy() {
        show(8)
        drag(from = NO_ITEM_ID, toRow = 0f)
        assertEquals(List(8) { "$it" }, songs.shown.map { it.id })
    }

    @Test fun aMovingFingerRecomposesNeitherTheListNorItsRows() {
        show(1000)
        val node = compose.onNodeWithTag("list")
        compose.mainClock.autoAdvance = false
        node.performTouchInput {
            down(Offset(width - 22.dp.toPx(), 75.dp.toPx()))
            moveBy(Offset(0f, 40.dp.toPx()))
        }
        repeat(3) { compose.mainClock.advanceTimeByFrame() }
        val before = listCompositions to rowCompositions
        repeat(16) {
            node.performTouchInput { moveBy(Offset(0f, 10.dp.toPx())) }
            compose.mainClock.advanceTimeByFrame()
        }
        assertEquals(before, listCompositions to rowCompositions)
        assertTrue(before.second > 0)
        node.performTouchInput { up() }
        compose.mainClock.autoAdvance = true
        compose.waitForIdle()
        assertEquals(listOf("0", "2", "3", "4", "5", "1"), first)
    }

    private companion object {
        const val NO_ITEM_ID = 6
    }
}
