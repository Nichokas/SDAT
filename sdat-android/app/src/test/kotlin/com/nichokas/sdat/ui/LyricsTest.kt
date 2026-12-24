package com.nichokas.sdat.ui

import com.nichokas.sdat.core.PageLoad
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.tonearm_ffi.LyricLine
import uniffi.tonearm_ffi.Lyrics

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
}
