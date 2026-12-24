package com.nichokas.sdat.ui

import com.nichokas.sdat.core.PageLoad
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.currentTime
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.tonearm_ffi.LyricLine
import uniffi.tonearm_ffi.Lyrics

@OptIn(ExperimentalCoroutinesApi::class)
class LyricsTest {
    private val lines = listOf(LyricLine(5.0, "one"), LyricLine(9.5, ""), LyricLine(14.0, "two"))

    @Test fun noLineIsCurrentBeforeTheFirst() {
        assertEquals(-1, currentLine(lines, 4.9))
        assertEquals(-1, currentLine(emptyList(), 30.0))
    }

    @Test fun aLineStaysCurrentUntilTheNextStarts() {
        assertEquals(0, currentLine(lines, 5.0))
        assertEquals(0, currentLine(lines, 9.4))
        assertEquals(1, currentLine(lines, 9.5))
        assertEquals(2, currentLine(lines, 500.0))
    }

    @Test fun lyricsAndTheirAbsenceAreAskedForOnce() = runBlocking {
        val asked = mutableListOf<String>()
        val cache = LyricsCache { id -> asked += id; if (id == "none") null else Lyrics.Plain(id) }
        repeat(2) {
            assertEquals(PageLoad.Ready(null), cache.load("none"))
            assertEquals(PageLoad.Ready(Lyrics.Plain("a")), cache.load("a"))
        }
        assertEquals(listOf("none", "a"), asked)
    }

    @Test fun aFailureIsAskedForAgain() = runBlocking {
        var attempts = 0
        val cache = LyricsCache { if (++attempts == 1) error("offline") else null }
        assertTrue(cache.load("a") is PageLoad.Failed)
        assertEquals(PageLoad.Loading, cache.cached("a"))
        assertEquals(PageLoad.Ready(null), cache.load("a"))
    }

    @Test fun aPreloadAndThePaneAskOnce() = runTest {
        var asked = 0
        val cache = LyricsCache { asked++; delay(1_000); Lyrics.Plain(it) }
        val preload = launch { cache.preload("a") }
        delay(100)
        assertEquals(PageLoad.Ready(Lyrics.Plain("a")), cache.load("a"))
        preload.join()
        assertEquals(1, asked)
    }

    @Test fun aFailedPreloadLeavesTheRetryToThePane() = runTest {
        var attempts = 0
        val cache = LyricsCache { if (++attempts == 1) error("offline") else Lyrics.Plain(it) }
        cache.preload("a")
        assertEquals(PageLoad.Ready(Lyrics.Plain("a")), cache.load("a"))
    }

    /** The lines shown after a tick at [position], each with the milliseconds it took. */
    private fun shown(position: Double, advancing: Boolean = true, before: Int = -1): List<Pair<Int, Long>> {
        val seen = mutableListOf<Pair<Int, Long>>()
        runTest { followLines(lines, position, advancing, before) { seen += it to currentTime } }
        return seen
    }

    @Test fun aLineLightsUpBetweenTwoTicks() {
        val (first, second) = shown(9.15, before = 0)
        assertEquals(0 to 0L, first)
        assertEquals(1, second.first)
        assertEquals(200.0, second.second.toDouble(), 2.0)
    }

    @Test fun nothingLightsUpAheadWhilePausedOrFarFromTheNextLine() {
        assertEquals(listOf(0 to 0L), shown(9.15, advancing = false, before = 0))
        assertEquals(listOf(0 to 0L), shown(7.0, before = 0))
    }

    @Test fun aTickThatLagsDoesNotTakeALineBack() {
        assertEquals(listOf(1 to 0L), shown(9.3, before = 1))
    }

    @Test fun aSeekBackwardsShowsTheEarlierLine() {
        assertEquals(listOf(0 to 0L), shown(6.0, before = 2))
        assertEquals(listOf(-1 to 0L), shown(1.0, before = 2))
    }
}
