package com.nichokas.sdat.core

import java.io.IOException
import kotlin.random.Random
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.tonearm_ffi.HandoffLocal
import uniffi.tonearm_ffi.HandoffRepeat

class AutoplayTest {
    /** A player with a queue: every start bumps the entry, every change is followed by a sync. */
    private class Player(scope: CoroutineScope) {
        val queue = PlayQueue<String>(Random(7)) { it }
        var entry = 0
        var on = true
        var endless = false
        var following = false
        var awaitingUpNext = false
        var online = true

        /** The tracks whose radio was asked for, and the requests still to be answered. */
        val asked = mutableListOf<String>()
        val requests = ArrayDeque<CompletableDeferred<List<List<String>>>>()
        var pagesRead = 0
        var extended = 0

        val autoplay: Autoplay<String> = Autoplay(
            queue,
            scope,
            end = { queueEnd(queue, entry, on, endless, following, awaitingUpNext) },
            online = { online },
            radio = { t ->
                asked += t
                val answer = CompletableDeferred<List<List<String>>>().also { requests += it }
                flow {
                    answer.await().forEach {
                        pagesRead++
                        emit(it)
                    }
                }
            },
            extended = {
                extended++
                sync()
            },
        )

        fun sync() { autoplay.sync() }

        fun play(vararg tracks: String, startAt: Int = 0) {
            queue.play(tracks.toList(), startAt)
            started()
        }

        fun started() {
            entry++
            sync()
        }

        /** The current track's natural end: what plays on, null when the queue stops there. */
        fun end(): String? = queue.advance(manual = false)?.also { started() }

        suspend fun answer(vararg pages: List<String>) {
            requests.removeFirst().complete(pages.toList())
            settle()
        }

        suspend fun fail() {
            requests.removeFirst().completeExceptionally(IOException("down"))
            settle()
        }
    }

    private fun test(body: suspend CoroutineScope.(Player) -> Unit) = runBlocking {
        val scope = CoroutineScope(coroutineContext + Job())
        try {
            scope.body(Player(scope))
        } finally {
            scope.cancel()
        }
    }

    @Test fun theLastTracksRadioFollowsItWhileItPlays() = test { p ->
        p.play("a", "b", startAt = 1)
        settle()
        assertEquals(listOf("b"), p.asked)
        p.answer(listOf("r1", "r2"))
        assertEquals("b", p.queue.current)
        assertEquals(listOf("r1", "r2"), p.queue.upNext)
        assertEquals("r1", p.queue.preloadable)
        assertEquals(1, p.extended)
        assertEquals("r1", p.end())
    }

    @Test fun nothingIsAskedWhileATrackFollows() = test { p ->
        p.play("a", "b")
        settle()
        p.queue.addToQueue(listOf("x"))
        p.queue.jumpToUpNext(0)
        p.started()
        settle()
        assertEquals(emptyList<String>(), p.asked)
    }

    @Test fun theQueueGoesOnFromItsNewLastTrack() = test { p ->
        p.play("a")
        settle()
        p.answer(listOf("r1", "r2"))
        assertEquals("r1", p.end())
        settle()
        assertEquals(listOf("a"), p.asked)
        assertEquals("r2", p.end())
        settle()
        assertEquals(listOf("a", "r2"), p.asked)
        p.answer(listOf("a", "r1", "s1"))
        assertEquals("s1", p.end())
        assertEquals(listOf("a", "r1", "r2", "s1"), p.queue.tracks)
    }

    @Test fun songsAlreadyQueuedOrPlayedAreSkipped() = test { p ->
        p.play("a", "b", "c", startAt = 2)
        settle()
        p.answer(listOf("c", "a", "r1", "b", "r1", "r2"))
        assertEquals(listOf("r1", "r2"), p.queue.upNext)
    }

    @Test fun furtherPagesAreReadOnlyUntilOneHasNewSongs() = test { p ->
        p.play("a", "b", startAt = 1)
        settle()
        p.answer(*Array(8) { emptyList<String>() }, listOf("a", "b"), listOf("b", "r1"), listOf("r2"))
        assertEquals(listOf("r1"), p.queue.upNext)
        assertEquals(listOf("b"), p.asked)
        assertEquals(10, p.pagesRead)
    }

    @Test fun aTrackWithoutARadioOrNewSongsIsAskedForOnce() {
        for (pages in listOf(emptyList(), listOf(listOf("a", "b")))) test { p ->
            p.play("a", "b", startAt = 1)
            settle()
            p.answer(*pages.toTypedArray())
            p.sync()
            assertTrue(noWait(p))
            assertEquals(listOf("b"), p.asked)
            assertEquals(listOf("a", "b"), p.queue.tracks)
            assertEquals(0, p.extended)
        }
    }

    @Test fun aFailedRequestIsTriedOnceMore() = test { p ->
        p.play("a")
        settle()
        p.fail()
        assertFalse(p.autoplay.fetching)
        p.sync()
        settle()
        assertTrue(p.autoplay.fetching)
        p.fail()
        repeat(3) {
            p.sync()
            settle()
        }
        assertFalse(p.autoplay.fetching)
        assertEquals(listOf("a", "a"), p.asked)
        assertNull(p.end())
    }

    @Test fun aWaitAtTheEndLastsUntilTheSongsArrive() = test { p ->
        p.play("a")
        val wait = async { p.autoplay.await() }
        settle()
        assertFalse(wait.isCompleted)
        p.answer(listOf("r1"))
        assertTrue(wait.isCompleted)
        assertEquals("r1", p.end())
    }

    @Test fun aSkipBeforeTheLastTrackLoadsAsksForItsRadio() = test { p ->
        p.queue.play(listOf("a"))
        val wait = async { p.autoplay.await() }
        settle()
        p.answer(listOf("r1"))
        assertTrue(wait.isCompleted)
        assertEquals("r1", p.end())
    }

    @Test fun aSeekDuringTheWaitKeepsTheSongsOnTheirWay() = test { p ->
        p.play("a")
        val wait = async { p.autoplay.await() }
        settle()
        wait.cancel()
        p.sync()
        settle()
        assertEquals(listOf("a"), p.asked)
        p.answer(listOf("r1"))
        assertEquals("r1", p.end())
    }

    @Test fun aWaitAtTheEndAsksOnceMoreAfterAFailure() = test { p ->
        p.play("a")
        val wait = async { p.autoplay.await() }
        settle()
        p.fail()
        assertFalse(wait.isCompleted)
        p.answer(listOf("r1"))
        assertTrue(wait.isCompleted)
        assertEquals(listOf("r1"), p.queue.upNext)
    }

    @Test fun aWaitAtTheEndGivesUpAfterTheSecondFailure() = test { p ->
        p.play("a")
        val wait = async { p.autoplay.await() }
        settle()
        p.fail()
        p.fail()
        assertTrue(wait.isCompleted)
        assertEquals(listOf("a", "a"), p.asked)
    }

    @Test fun offlineNothingIsAskedUntilTheConnectionIsBack() = test { p ->
        p.online = false
        p.play("a")
        assertTrue(noWait(p))
        assertEquals(emptyList<String>(), p.asked)
        p.online = true
        val wait = async { p.autoplay.await() }
        settle()
        p.answer(listOf("r1"))
        assertTrue(wait.isCompleted)
        assertEquals(listOf("r1"), p.queue.upNext)
    }

    /** What leaves the queue with nothing to continue from. */
    private val endings: Map<String, (Player) -> Unit> = mapOf(
        "repeat all" to { it.queue.cycleRepeat() },
        "repeat one" to {
            it.queue.cycleRepeat()
            it.queue.cycleRepeat()
        },
        "Listen Together guest" to { it.following = true },
        "Discover" to { it.endless = true },
        "handoff's tracks on their way" to { it.awaitingUpNext = true },
        "setting off" to { it.on = false },
        "Play Next" to { it.queue.playNext(listOf("x")) },
        "Add to Queue" to { it.queue.addToQueue(listOf("x")) },
        "sign-out" to { it.queue.clear() },
        "new list" to {
            it.queue.play(listOf("n1", "n2"))
            it.entry++
        },
    )

    /** What leaves it with another play to continue from. */
    private val replacements: Map<String, (Player) -> Unit> = mapOf(
        "new list of one track" to {
            it.queue.play(listOf("n1"))
            it.entry++
        },
        "the same list again" to {
            it.queue.play(listOf("a"))
            it.entry++
        },
        "the same track from the start" to { it.entry++ },
    )

    @Test fun nothingIsAskedWithNothingToContinueFrom() {
        for ((name, happen) in endings) test { p ->
            p.queue.play(listOf("a"))
            happen(p)
            p.sync()
            assertTrue(name, noWait(p))
            assertEquals(name, emptyList<String>(), p.asked)
        }
    }

    @Test fun aLateAnswerNeverChangesAQueueItWasNotAskedFor() {
        for ((name, happen) in endings + replacements) for (synced in listOf(false, true)) test { p ->
            p.play("a")
            settle()
            happen(p)
            if (synced) p.sync()
            settle()
            val tracks = p.queue.tracks
            val userQueue = p.queue.userQueue
            p.answer(listOf("r1", "r2"))
            assertEquals(name, tracks, p.queue.tracks)
            assertEquals(name, userQueue, p.queue.userQueue)
            assertEquals(name, 0, p.extended)
        }
    }

    @Test fun aWaitAtTheEndGivesWayAtOnce() {
        for ((name, happen) in endings) test { p ->
            p.play("a")
            val wait = async { p.autoplay.await() }
            settle()
            happen(p)
            p.sync()
            settle()
            assertTrue(name, wait.isCompleted)
        }
    }

    @Test fun aNewListsLastTrackIsAskedForInstead() = test { p ->
        p.play("a")
        settle()
        p.play("b")
        settle()
        assertEquals(listOf("a", "b"), p.asked)
        p.answer(listOf("old"))
        p.answer(listOf("new"))
        assertEquals(listOf("b", "new"), p.queue.tracks)
    }

    @Test fun aStopDropsTheSongsOnTheirWayAndPlayingAgainAsksAgain() = test { p ->
        p.play("a")
        settle()
        p.autoplay.drop()
        p.answer(listOf("old"))
        assertEquals(listOf("a"), p.queue.tracks)
        p.sync()
        settle()
        p.answer(listOf("r1"))
        assertEquals(listOf("r1"), p.queue.upNext)
    }

    @Test fun playingAgainAfterAStopAtTheEndAsksAgain() = test { p ->
        p.play("a")
        settle()
        p.answer()
        p.autoplay.drop()
        p.sync()
        settle()
        assertEquals(listOf("a", "a"), p.asked)
    }

    @Test fun anAnswerDuringAnotherQueueDoesNotCountAsNone() = test { p ->
        p.play("a")
        settle()
        p.endless = true
        p.answer(listOf("r1"))
        p.endless = false
        p.sync()
        settle()
        assertEquals(listOf("a", "a"), p.asked)
    }

    @Test fun turningItBackOnAsksAgain() = test { p ->
        p.play("a")
        settle()
        p.on = false
        p.sync()
        p.on = true
        p.sync()
        settle()
        p.answer(listOf("old"))
        p.answer(listOf("r1"))
        assertEquals(listOf("r1"), p.queue.upNext)
    }

    @Test fun songsTheUserRemovesAreNotReplaced() = test { p ->
        p.play("a")
        settle()
        p.answer(listOf("r1"), listOf("r2"))
        p.queue.remove(p.queue.upcomingSlice, 0)
        p.sync()
        settle()
        assertEquals(listOf("a"), p.asked)
        assertNull(p.end())
    }

    @Test fun previousAndShuffleTreatTheSongsLikeAnyOther() = test { p ->
        p.play("a", "b", "c", startAt = 2)
        settle()
        p.answer(listOf("r1", "r2", "r3"))
        assertEquals("r1", p.end())
        assertEquals("c", p.queue.previous())
        p.queue.setShuffle(true, reorder = true)
        assertEquals(setOf("r1", "r2", "r3"), p.queue.upNext.toSet())
        p.queue.setShuffle(false, reorder = true)
        assertEquals(listOf("a", "b", "c", "r1", "r2", "r3"), p.queue.tracks)
        assertEquals("c", p.queue.current)
    }

    @Test fun aShuffledQueueGoesOnAfterTheLastTrackOfItsPlayingOrder() = test { p ->
        p.queue.playShuffled(listOf("a", "b", "c"))
        p.queue.jumpToUpNext(1)
        p.started()
        settle()
        val last = p.queue.current
        assertEquals(listOf(last), p.asked)
        p.answer(listOf("r1", "r2"))
        assertEquals(listOf("r1", "r2"), p.queue.upNext)
        p.queue.setShuffle(false, reorder = true)
        assertEquals(listOf("a", "b", "c", "r1", "r2"), p.queue.tracks)
        assertEquals(last, p.queue.current)
    }

    @Test fun aRelaunchKeepsTheSongsAndGoesOnFromTheLast() = test { p ->
        p.play("a", "b", startAt = 1)
        settle()
        p.answer(listOf("r1", "r2"))
        p.end()
        val saved = p.queue.saved(1, endless = false)
        val state = SavedState(1, "r1", p.queue.index, 0.0, p.queue.repeat, p.queue.shuffle)

        p.queue.restore(saved, state)
        p.started()
        assertEquals(listOf("a", "b"), p.queue.played)
        assertEquals("r2", p.end())
        settle()
        p.answer(listOf("a", "b", "s1"))
        assertEquals(listOf("s1"), p.queue.upNext)
    }

    @Test fun aHandoffHandsTheSongsOver() = test { p ->
        p.play("a")
        settle()
        p.answer(listOf("r1", "r2"))
        val local = handoffLocal(
            p.queue.current, p.queue.userQueue, p.queue.upNext, p.queue.played, p.endless, positionMs = 0, playing = true, p.queue.repeat,
        )
        assertEquals(HandoffLocal("a", listOf("r1", "r2"), emptyList(), false, 0, true, HandoffRepeat.OFF), local)
    }

    private companion object {
        /** A wait at the end ends at once: no songs are on their way, and none are asked for. */
        suspend fun CoroutineScope.noWait(p: Player): Boolean {
            val wait = async { p.autoplay.await() }
            settle()
            return wait.isCompleted
        }

        /** Lets everything that can run now run. */
        suspend fun settle() = repeat(10) { yield() }
    }
}
