package com.nichokas.sdat.core

import java.io.IOException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.tonearm_ffi.Track

class PlaylistSongsTest {
    /** "a1" is the first occurrence of track "a"; "a" alone has no item ID. */
    private fun song(row: String) = Track(
        id = row.take(1),
        title = row,
        version = "",
        durationSecs = 180u,
        explicit = false,
        streamable = true,
        artists = emptyList(),
        album = null,
        playlistItemId = row.takeIf { it.length > 1 },
    )

    private fun songs(vararg rows: String) = PlaylistSongs(rows.map(::song))

    private val PlaylistSongs.rows get() = shown.map { it.title }

    private fun PlaylistSongs.dragged(from: Int, to: Int) = moved(move(from, to)!!)

    @Test fun aSongGoesBeforeTheRowItIsDroppedOver() {
        val list = songs("a1", "b1", "c1", "d1")
        assertEquals(SongMove("a", "a1", "d1"), list.move(0, 2))
        assertEquals(listOf("b1", "c1", "a1", "d1"), list.dragged(0, 2).rows)
        assertEquals(SongMove("d", "d1", "b1"), list.move(3, 1))
        assertEquals(listOf("a1", "d1", "b1", "c1"), list.dragged(3, 1).rows)
    }

    @Test fun aSongDroppedLastGoesBeforeNothing() {
        val list = songs("a1", "b1", "c1")
        assertEquals(SongMove("a", "a1", null), list.move(0, 2))
        assertEquals(listOf("b1", "c1", "a1"), list.dragged(0, 2).rows)
    }

    @Test fun onlyTheDraggedOccurrenceOfARepeatedTrackMoves() {
        val list = songs("a1", "b1", "a2", "c1")
        assertEquals(SongMove("a", "a2", "a1"), list.move(2, 0))
        assertEquals(listOf("a2", "a1", "b1", "c1"), list.dragged(2, 0).rows)
    }

    @Test fun droppingARowWhereItWasTellsTidalNothing() {
        assertNull(songs("a1", "b1").move(1, 1))
        assertNull(songs("a1", "b1").move(0, 7))
        // Both places are "before c1", so TIDAL could not tell them apart.
        assertNull(songs("a1", "x", "b1", "c1").move(2, 1))
    }

    @Test fun rowsWithoutAnItemIdStayAndCanBePassed() {
        val list = songs("a1", "x", "b1", "y")
        assertNull(list.move(1, 0))
        // "x" can't be named, so "before x" becomes "before b1".
        assertEquals(SongMove("a", "a1", "b1"), list.move(0, 1))
        assertEquals(listOf("x", "a1", "b1", "y"), list.dragged(0, 1).rows)
        assertEquals(SongMove("b", "b1", null), list.move(2, 3))
        assertEquals(listOf("a1", "x", "y", "b1"), list.dragged(2, 3).rows)
    }

    @Test fun removingASongDropsItsWaitingMoves() {
        val list = songs("a1", "b1", "c1").dragged(0, 2).removed("a1")
        assertEquals(listOf("b1", "c1"), list.rows)
        assertEquals(emptyList<SongMove>(), list.pending)
    }

    private inner class Tidal(scope: CoroutineScope, vararg rows: String) {
        val sent = mutableListOf<SongMove>()
        val answers = mutableListOf<CompletableDeferred<Unit>>()
        val errors = mutableListOf<String>()
        var now: List<Track>? = null
        val sending = Mutex()
        val mover = SongMover(
            scope,
            send = { move -> sent += move; CompletableDeferred<Unit>().also { answers += it }.await() },
            reload = { now },
            onRefused = { errors += it },
            sending,
        ).also { it.songs = songs(*rows) }

        val rows get() = mover.songs.rows
    }

    @Test fun movesShowAtOnceAndReachTidalOneAtATimeInOrder() = runBlocking<Unit> {
        val tidal = Tidal(this, "a1", "b1", "c1")
        assertTrue(tidal.mover.move(0, 2))
        assertTrue(tidal.mover.move(1, 0))
        assertEquals(listOf("c1", "b1", "a1"), tidal.rows)
        yield()
        assertEquals(listOf(SongMove("a", "a1", null)), tidal.sent)

        tidal.answers[0].complete(Unit)
        yield()
        assertEquals(listOf(SongMove("a", "a1", null), SongMove("c", "c1", "b1")), tidal.sent)
        tidal.answers[1].complete(Unit)
        yield()
        assertEquals(listOf("c1", "b1", "a1"), tidal.rows)
        assertEquals(songs("c1", "b1", "a1"), tidal.mover.songs)
    }

    @Test fun aPageThatOpensAgainWaitsForEveryMove() = runBlocking<Unit> {
        val tidal = Tidal(this, "a1", "b1", "c1")
        tidal.mover.move(0, 2)
        tidal.mover.move(0, 1)
        yield()
        var opened = false
        launch { tidal.sending.withLock { opened = true } }
        yield()
        tidal.answers[0].complete(Unit)
        repeat(3) { yield() }
        assertFalse(opened)
        tidal.answers[1].complete(Unit)
        repeat(3) { yield() }
        assertTrue(opened)
    }

    @Test fun aMoveAfterTheQueueRanDryIsSentToo() = runBlocking<Unit> {
        val tidal = Tidal(this, "a1", "b1")
        tidal.mover.move(0, 1)
        yield()
        tidal.answers[0].complete(Unit)
        yield()
        tidal.mover.move(0, 1)
        yield()
        assertEquals(2, tidal.sent.size)
        tidal.answers[1].complete(Unit)
    }

    @Test fun aRefusedMoveShowsWhyAndPutsBackWhatTidalHas() = runBlocking<Unit> {
        val tidal = Tidal(this, "a1", "b1", "c1")
        tidal.mover.move(0, 1)
        tidal.mover.move(2, 0)
        tidal.mover.move(0, 2)
        yield()
        tidal.answers[0].complete(Unit)
        yield()
        tidal.answers[1].completeExceptionally(IOException("offline"))
        yield()
        // The accepted move stays; the refused one and the one behind it are gone.
        assertEquals(listOf("b1", "a1", "c1"), tidal.rows)
        assertEquals(listOf("Can't reach TIDAL. Check your connection."), tidal.errors)
        assertEquals(2, tidal.sent.size)
    }

    @Test fun afterARefusalTheListIsTheOneTidalAnswers() = runBlocking<Unit> {
        val tidal = Tidal(this, "a1", "b1", "c1")
        // The answer got lost, but the move went through, and someone else added a song.
        tidal.now = songs("b1", "c1", "a1", "d1").saved
        tidal.mover.move(0, 2)
        yield()
        tidal.answers[0].completeExceptionally(IOException("timeout"))
        yield()
        assertEquals(listOf("b1", "c1", "a1", "d1"), tidal.rows)
    }

    @Test fun nothingMovesBetweenARefusalAndWhatTidalAnswers() = runBlocking<Unit> {
        val fresh = CompletableDeferred<List<Track>?>()
        var sent = 0
        val mover = SongMover(
            this,
            send = { if (++sent == 1) throw IOException("timeout") },
            reload = { fresh.await() },
            onRefused = {},
        )
        mover.songs = songs("a1", "b1", "c1")
        mover.move(0, 2)
        yield()
        assertFalse(mover.move(0, 1))
        fresh.complete(songs("c1", "a1", "b1").saved)
        yield()
        assertEquals(songs("c1", "a1", "b1"), mover.songs)
        assertTrue(mover.move(0, 1))
        yield()
        assertEquals(2, sent)
    }

    @Test fun nothingMovesWhileTidalCannotSayWhatItHas() = runBlocking<Unit> {
        val tidal = Tidal(this, "a1", "b1")
        tidal.mover.move(0, 1)
        yield()
        tidal.answers[0].completeExceptionally(IOException("offline"))
        yield()
        assertEquals(listOf("a1", "b1"), tidal.rows)
        assertFalse(tidal.mover.move(0, 1))
    }

    @Test fun aDragThatChangesNothingIsNotSent() = runBlocking<Unit> {
        val tidal = Tidal(this, "a1", "b1")
        assertFalse(tidal.mover.move(0, 0))
        yield()
        assertEquals(emptyList<SongMove>(), tidal.sent)
    }
}
