package com.nichokas.sdat.core

import java.io.IOException
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.tonearm_ffi.Artist
import uniffi.tonearm_ffi.ArtistOverview
import uniffi.tonearm_ffi.FavouriteKind

class DetailTest {
    @Test fun subtitleLeavesOutMissingParts() {
        assertEquals("Daft Punk · 2001", joinDot("Daft Punk", year("2001-03-12")))
        assertEquals("Daft Punk", joinDot("Daft Punk", year(null)))
        assertEquals("Playlist", joinDot(null, "Playlist"))
    }

    @Test fun mosaicNeedsFourDistinctCovers() {
        assertEquals(listOf("a", "b", "c", "d"), mosaicCovers(listOf("a", null, "a", "b", "c", "b", "d", "e")))
        assertEquals(emptyList<String>(), mosaicCovers(listOf("a", "b", "a", "c", null)))
    }

    @Test fun ownPlaylistsHaveNoFavourite() {
        assertNull(playlistFavourite(isMix = false, own = true))
        assertEquals(FavouriteKind.MIX, playlistFavourite(isMix = true, own = false))
        assertEquals(FavouriteKind.PLAYLIST, playlistFavourite(isMix = false, own = false))
    }

    private fun pages(vararg pages: List<Int>?): suspend () -> List<Int>? {
        val queue = pages.toMutableList()
        return { if (queue.isEmpty()) null else queue.removeAt(0) }
    }

    private fun drain(loaded: Int, cap: Int, next: suspend () -> List<Int>?): List<List<Int>> {
        val got = mutableListOf<List<Int>>()
        runBlocking { pageThrough(loaded, cap, next) { got += it } }
        return got
    }

    @Test fun pagingStopsAtAMissingPageButNotAnEmptyOne() {
        assertEquals(listOf(listOf(1, 2), emptyList(), listOf(4)), drain(0, 100, pages(listOf(1, 2), emptyList(), listOf(4))))
        assertEquals(listOf(listOf(1)), drain(0, 100, pages(listOf(1), null, listOf(2))))
    }

    @Test fun pagingStopsAtTheCapCountingWhatIsLoaded() {
        assertEquals(listOf(listOf(1, 2)), drain(3, 5, pages(listOf(1, 2), listOf(3))))
        assertEquals(listOf(listOf(1, 2)), drain(3, 5, pages(listOf(1, 2, 3))))
        assertEquals(emptyList<List<Int>>(), drain(5, 5, pages(listOf(1))))
    }

    @Test fun onlyTheLastPageMakesTheListComplete() = runBlocking {
        assertTrue(pageThrough(0, 100, pages(listOf(1), null)) {})
        assertTrue(pageThrough(3, 100, pages()) {})
        assertTrue(pageThrough(0, 2, pages(listOf(1, 2), emptyList(), null)) {})
        assertFalse(pageThrough(0, 2, pages(listOf(1, 2), listOf(3))) {})
    }

    @Test fun aFailedPageKeepsArrivedTracksAndLetsPagingResume() {
        val got = mutableListOf<Int>()
        var calls = 0
        val next: suspend () -> List<Int>? = {
            when (calls++) {
                0 -> listOf(1)
                1 -> throw IOException("offline")
                else -> listOf(2)
            }
        }
        assertThrows(IOException::class.java) {
            runBlocking { pageThrough(0, 2, next) { got += it } }
        }
        assertEquals(listOf(1), got)

        runBlocking { pageThrough(got.size, 2, next) { got += it } }
        assertEquals(listOf(1, 2), got)
        assertEquals(4, calls)
    }

    @Test fun artistCacheClearEmptiesOverviewsAndHints() {
        ArtistCache.clear()
        try {
            val overview = ArtistOverview(Artist("a1", "Daft Punk", "https://pic", "bio", 10L), emptyList(), emptyList())
            ArtistCache.overviews["a1"] = overview
            ArtistCache.hint("a1", "Daft Punk", "https://pic")
            ArtistCache.clear()
            assertTrue(ArtistCache.overviews.isEmpty())
            assertTrue(ArtistCache.hints.isEmpty())
        } finally {
            ArtistCache.clear()
        }
    }
}
