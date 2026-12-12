package com.nichokas.sdat.ui

import com.nichokas.sdat.core.OwnPlaylists
import com.nichokas.sdat.core.PageLoad
import com.nichokas.sdat.core.Sort
import com.nichokas.sdat.core.TIMED_OUT
import java.io.IOException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.job
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.tonearm_ffi.FfiException
import uniffi.tonearm_ffi.NoHandle
import uniffi.tonearm_ffi.Playlist
import uniffi.tonearm_ffi.SortDirection
import uniffi.tonearm_ffi.Track
import uniffi.tonearm_ffi.TrackOrder
import uniffi.tonearm_ffi.TrackPager
import uniffi.tonearm_ffi.TrackSort

@OptIn(ExperimentalCoroutinesApi::class)
class PlaylistModelTest {
    private val byTitle = Sort(TrackSort.TITLE, SortDirection.ASCENDING)
    private val byAlbum = Sort(TrackSort.ALBUM, SortDirection.DESCENDING)

    private fun songs(vararg ids: String) =
        ids.map { Track(it, "Song $it", "", 180u, false, true, emptyList(), null, playlistItemId = "item $it") }

    private class Pager(val order: TrackOrder?) : TrackPager(NoHandle) {
        val answers = mutableListOf<CompletableDeferred<List<Track>?>>()

        override suspend fun nextPage() = CompletableDeferred<List<Track>?>().also { answers += it }.await()
    }

    private inner class Page(val scope: TestScope) {
        var header: suspend () -> Playlist = { Playlist("p", "Mine", "", false, "Sam", null, null, 3u, 600u, null) }
        val pagers = mutableListOf<Pager>()
        val flashes = mutableListOf<String>()
        val moves = mutableListOf<CompletableDeferred<Unit>>()
        val model = PlaylistModel(
            "p",
            scope = CoroutineScope(scope.coroutineContext + Job(scope.coroutineContext.job)),
            moveScope = scope,
            header = { header() },
            open = { order -> Pager(order).also { pagers += it } },
            sendMove = { CompletableDeferred<Unit>().also { moves += it }.await() },
            loadOwn = {},
            flash = { flashes += it },
        )

        val rows get() = model.mover.songs.shown.map { it.id }
        val page get() = (model.state as PageLoad.Ready).value

        suspend fun answer(pager: Int, call: Int, songs: List<Track>?) {
            pagers[pager].answers[call].complete(songs)
            settle()
        }

        suspend fun sort(by: Sort<TrackSort>?) {
            model.sort(by)
            settle()
        }

        suspend fun open(vararg ids: String) {
            model.load()
            settle()
            answer(0, 0, songs(*ids))
        }
    }

    private fun test(body: suspend Page.() -> Unit) = runTest {
        val page = Page(this)
        page.body()
        page.model.close()
        OwnPlaylists.clear()
    }

    private suspend fun settle() = repeat(8) { yield() }

    @Test fun opensInThePlaylistsOwnOrder() = test {
        open("b", "a")
        assertNull(pagers.single().order)
        assertEquals(listOf("b", "a"), rows)
    }

    @Test fun retryResumesAfterUnavailablePagesBeforeTheFirstSong() = test {
        model.load()
        settle()
        pagers.single().answers.single().completeExceptionally(FfiException.Other("No available items in eight pages"))
        settle()
        assertTrue(model.state is PageLoad.Failed)
        model.load()
        settle()
        assertEquals(1, pagers.size)
        answer(0, 1, songs("a"))
        answer(0, 2, null)
        assertEquals(listOf("a"), rows)
        assertTrue(page.complete)
    }

    @Test fun retryKeepsTheSongsThatArrivedAfterTheDeadline() = test {
        model.load()
        scope.advanceTimeBy(13_000)
        assertEquals(PageLoad.Failed(TIMED_OUT), model.state)
        answer(0, 0, songs("a"))
        assertEquals(PageLoad.Failed(TIMED_OUT), model.state)
        model.load()
        settle()
        assertEquals(1, pagers.size)
        answer(0, 1, songs("b"))
        answer(0, 2, null)
        assertEquals(listOf("a", "b"), rows)
        assertTrue(page.complete)
    }

    @Test fun retryJoinsThePendingReadUntilThePageCloses() = test {
        model.load()
        scope.advanceTimeBy(13_000)
        model.load()
        settle()
        assertEquals(1, pagers.single().answers.size)
        model.close()
        assertTrue(pagers.single().uniffiIsDestroyed)
        answer(0, 0, songs("late"))
        assertTrue(rows.isEmpty())
    }

    @Test fun aFailedHeaderDoesNotLoseTheFirstSongsOnRetry() = test {
        val retry = header
        val pending = CompletableDeferred<Playlist>()
        header = { pending.await() }
        model.load()
        settle()
        answer(0, 0, songs("a"))
        pending.completeExceptionally(IOException())
        settle()
        assertTrue(pagers.single().uniffiIsDestroyed)
        header = retry
        model.load()
        settle()
        answer(1, 0, songs("a"))
        assertEquals(listOf("a"), rows)
    }

    @Test fun anotherOrderStartsOverFromItsFirstPage() = test {
        open("b", "a")
        answer(0, 1, songs("c"))
        sort(byTitle)
        assertEquals(TrackOrder(TrackSort.TITLE, SortDirection.ASCENDING), pagers[1].order)
        assertEquals(emptyList<String>(), rows)
        assertTrue(page.loadingMore)
        answer(1, 0, songs("a", "b"))
        answer(1, 1, songs("c"))
        answer(1, 2, null)
        assertEquals(listOf("a", "b", "c"), rows)
        assertFalse(page.loadingMore)
    }

    @Test fun aLatePageOfTheOldOrderIsDropped() = test {
        open("b", "a")
        sort(byTitle)
        answer(0, 1, songs("z"))
        assertEquals(emptyList<String>(), rows)
        sort(byAlbum)
        answer(1, 0, songs("y"))
        answer(2, 0, songs("a"))
        answer(1, 0, songs("y"))
        assertEquals(listOf("a"), rows)
        assertTrue(pagers.take(2).all { it.uniffiIsDestroyed })
        assertFalse(pagers[2].uniffiIsDestroyed)
    }

    @Test fun theSameOrderAgainLoadsNothing() = test {
        open("b", "a")
        sort(null)
        assertEquals(1, pagers.size)
        assertEquals(listOf("b", "a"), rows)
    }

    @Test fun anOrderThatFailsCanBeRetriedOrLeft() = test {
        open("b", "a")
        sort(byTitle)
        pagers[1].answers[0].completeExceptionally(IOException())
        settle()
        assertEquals("Can't reach TIDAL. Check your connection.", page.paginationError)
        model.retryMore()
        settle()
        assertNull(page.paginationError)
        answer(1, 1, songs("a"))
        assertEquals(listOf("a"), rows)
        pagers[1].answers[2].completeExceptionally(IOException())
        settle()
        sort(byAlbum)
        assertNull(page.paginationError)
        assertTrue(pagers[1].uniffiIsDestroyed)
    }

    @Test fun songsCanOnlyBeMovedInACompleteOwnOrder() = test {
        open("b", "a")
        assertFalse(model.canReorder)
        answer(0, 1, null)
        assertTrue(model.canReorder)
        sort(byTitle)
        answer(1, 0, songs("a", "b"))
        answer(1, 1, null)
        assertFalse(model.canReorder)
        sort(null)
        answer(2, 0, songs("b", "a"))
        assertFalse(model.canReorder)
        answer(2, 1, null)
        assertTrue(model.canReorder)
    }

    @Test fun aMoveBeingSentNeitherChangesASortedListNorGetsLost() = test {
        open("b", "a", "c")
        answer(0, 1, null)
        model.mover.move(0, 2)
        model.mover.move(0, 1)
        settle()
        sort(byTitle)
        answer(1, 0, songs("a", "b", "c"))
        moves[0].complete(Unit)
        settle()
        assertEquals("both moves reach TIDAL", 2, moves.size)
        assertEquals(listOf("a", "b", "c"), rows)
        moves[1].complete(Unit)
        settle()
        assertEquals(listOf("a", "b", "c"), rows)
    }

    @Test fun aRefusedMoveLoadsTheOwnOrderAgainBeforeTheNextOne() = test {
        open("b", "a")
        answer(0, 1, null)
        model.mover.move(0, 1)
        settle()
        moves[0].completeExceptionally(IOException())
        settle()
        assertEquals(1, flashes.size)
        assertFalse(model.canReorder)
        assertNull(pagers[1].order)
        answer(1, 0, songs("b", "a"))
        answer(1, 1, null)
        assertTrue(model.canReorder)
        assertEquals(listOf("b", "a"), rows)
    }

    @Test fun aMoveRefusedBehindASortedListLeavesItAlone() = test {
        open("b", "a")
        answer(0, 1, null)
        model.mover.move(0, 1)
        settle()
        sort(byTitle)
        answer(1, 0, songs("a", "b"))
        moves[0].completeExceptionally(IOException())
        settle()
        assertEquals(1, flashes.size)
        assertEquals(listOf("a", "b"), rows)
        assertEquals("coming back loads the own order anyway", 2, pagers.size)
    }

    @Test fun aSortWhileTheOwnOrderLoadsAgainKeepsTheSortedList() = test {
        open("b", "a")
        answer(0, 1, null)
        model.mover.move(0, 1)
        settle()
        moves[0].completeExceptionally(IOException())
        settle()
        sort(byTitle)
        answer(2, 0, songs("a", "b"))
        answer(1, 0, songs("b", "a"))
        answer(1, 1, null)
        assertEquals(listOf("a", "b"), rows)
        assertFalse(model.canReorder)
    }

    @Test fun movesThatTakeTooLongFailTheOwnOrderUntilRetry() = test {
        open("b", "a")
        answer(0, 1, null)
        model.mover.move(0, 1)
        settle()
        sort(byTitle)
        sort(null)
        scope.advanceTimeBy(13_000)
        assertEquals("never the order before the moves", 2, pagers.size)
        assertEquals(TIMED_OUT, page.paginationError)
        moves[0].complete(Unit)
        settle()
        model.retryMore()
        settle()
        answer(2, 0, songs("a", "b"))
        assertEquals(listOf("a", "b"), rows)
        assertNull(page.paginationError)
    }

    @Test fun theOwnOrderWaitsForTheMovesStillBeingSent() = test {
        open("b", "a")
        answer(0, 1, null)
        model.mover.move(0, 1)
        settle()
        sort(byTitle)
        assertEquals("a sorted list doesn't wait", 2, pagers.size)
        sort(null)
        assertEquals(2, pagers.size)
        moves[0].complete(Unit)
        settle()
        assertNull(pagers[2].order)
    }

    @Test fun aSongRemovedFromASortedListLeavesIt() = test {
        open("b", "a")
        sort(byTitle)
        answer(1, 0, songs("a", "b"))
        model.removed("item a")
        assertEquals(listOf("b"), rows)
    }

    @Test fun theArtworkKeepsTheSongsOfTheOwnOrder() = test {
        open("b", "a")
        sort(byTitle)
        answer(1, 0, songs("a", "b"))
        assertEquals(listOf("b", "a"), model.artwork.map { it.id })
        sort(null)
        assertEquals(listOf("b", "a"), model.artwork.map { it.id })
        answer(2, 0, songs("c", "a"))
        assertEquals(listOf("c", "a"), model.artwork.map { it.id })
    }

    @Test fun aClosedPageTakesNoMoreSongs() = test {
        open("b", "a")
        sort(byTitle)
        model.close()
        answer(1, 0, songs("a"))
        assertEquals(emptyList<String>(), rows)
        assertTrue(pagers[1].uniffiIsDestroyed)
    }
}
