package com.nichokas.sdat.core

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.tonearm_ffi.FavouriteTrack
import uniffi.tonearm_ffi.FavouriteTracksPage
import uniffi.tonearm_ffi.FavouriteTracksPager
import uniffi.tonearm_ffi.GenreCount
import uniffi.tonearm_ffi.NoHandle
import uniffi.tonearm_ffi.Track

class FavouriteSongsTest {
    private fun song(id: String, vararg genres: String) =
        FavouriteTrack(Track(id, "Song $id", "", 180u, false, true, emptyList(), null), genres.toList())

    private fun genre(id: String) = GenreCount(id, "Genre $id", 1u)

    private fun page(vararg songs: FavouriteTrack) = FavouriteTracksPage(songs.toList(), songs.flatMap { it.genreIds }.distinct().map(::genre))

    private class Pager : FavouriteTracksPager(NoHandle) {
        val answers = mutableListOf<CompletableDeferred<FavouriteTracksPage?>>()

        override suspend fun nextPage() = CompletableDeferred<FavouriteTracksPage?>().also { answers += it }.await()
    }

    private val FavouriteSongs.ids get() = loader.list.items.map { it.track.id }

    private suspend fun settle() = repeat(4) { yield() }

    @Test fun aSongIsUnderEveryGenreItHasAndKeepsItsPlace() {
        val songs = listOf(song("1", "rock", "indie"), song("2"), song("3", "indie"), song("4", "pop"))
        assertEquals(listOf("1", "3"), songs.ofGenre(genre("indie")).map { it.id })
        assertEquals(listOf("1"), songs.ofGenre(genre("rock")).map { it.id })
        assertEquals(listOf("1", "2", "3", "4"), songs.ofGenre(null).map { it.id })
    }

    @Test fun theChipsAreTheTwelveMostCommonGenres() {
        val genres = (1..20).map { genre("$it") }
        assertEquals((1..12).map { "$it" }, genreChips(genres, null).map { it.id })
        assertEquals(listOf("1", "2"), genreChips(genres.take(2), null).map { it.id })
        assertTrue(genreChips(emptyList(), null).isEmpty())
    }

    @Test fun theChosenChipIsFirstSoItCanAlwaysBeCleared() {
        val genres = (1..20).map { genre("$it") }
        assertEquals(listOf("3", "1", "2") + (4..12).map { "$it" }, genreChips(genres, genre("3")).map { it.id })
        assertEquals(listOf("19") + (1..11).map { "$it" }, genreChips(genres, genre("19")).map { it.id })
        assertEquals(listOf("19"), genreChips(emptyList(), genre("19")).map { it.id })
    }

    @Test fun withAGenreOnTheRestOfThePagesLoadOneAfterAnother() = runBlocking {
        val pager = Pager()
        val songs = FavouriteSongs(pager, this)
        songs.loader.more()
        settle()
        pager.answers[0].complete(page(song("1", "rock")))
        settle()
        assertEquals("loads only what it is asked for", 1, pager.answers.size)

        songs.loader.loadsAll = true
        settle()
        pager.answers[1].complete(page(song("2", "pop")))
        settle()
        assertEquals(listOf("1", "2"), songs.ids)
        assertFalse("not at its end before every page is in", songs.loader.list.done)
        pager.answers[2].complete(null)
        settle()
        assertTrue(songs.loader.list.done)
        assertEquals(3, pager.answers.size)
    }

    @Test fun aGenreChosenWhileAPageLoadsStillLoadsTheRest() = runBlocking<Unit> {
        val pager = Pager()
        val songs = FavouriteSongs(pager, this)
        songs.loader.more()
        settle()
        songs.loader.loadsAll = true
        pager.answers[0].complete(page(song("1")))
        settle()
        assertEquals(2, pager.answers.size)
        pager.answers[1].complete(null)
    }

    @Test fun clearingTheGenreStopsAfterThePageOnItsWay() = runBlocking {
        val pager = Pager()
        val songs = FavouriteSongs(pager, this)
        songs.loader.loadsAll = true
        settle()
        songs.loader.loadsAll = false
        pager.answers[0].complete(page(song("1")))
        settle()
        assertEquals(1, pager.answers.size)
    }

    @Test fun aFailedPageWaitsForRetryAndThenTheRestLoads() = runBlocking<Unit> {
        val pager = Pager()
        val songs = FavouriteSongs(pager, this)
        songs.loader.loadsAll = true
        settle()
        pager.answers[0].completeExceptionally(IllegalStateException())
        settle()
        assertEquals(1, pager.answers.size)
        songs.loader.retry()
        settle()
        pager.answers[1].complete(page(song("1")))
        settle()
        assertEquals(3, pager.answers.size)
        pager.answers[2].complete(null)
    }

    @Test fun theGenresAreThoseOfTheNewestPage() = runBlocking {
        val pager = Pager()
        val songs = FavouriteSongs(pager, this)
        songs.loader.loadsAll = true
        settle()
        pager.answers[0].complete(page(song("1", "rock")))
        settle()
        assertEquals(listOf("rock"), songs.genres.map { it.id })
        pager.answers[1].complete(page(song("2", "pop", "rock")))
        settle()
        assertEquals(listOf("pop", "rock"), songs.genres.map { it.id })
        pager.answers[2].complete(null)
        settle()
        assertEquals(listOf("pop", "rock"), songs.genres.map { it.id })
    }

    @Test fun anEmptyPageIsNotTheEnd() = runBlocking {
        val pager = Pager()
        val songs = FavouriteSongs(pager, this)
        songs.loader.more()
        settle()
        pager.answers[0].complete(page())
        settle()
        assertFalse(songs.loader.list.done)
        pager.answers[1].complete(page(song("1", "rock")))
        settle()
        assertEquals(listOf("1"), songs.ids)
        assertFalse(songs.loader.list.done)
    }

    @Test fun onceClosedNothingMoreLoadsOrArrives() = runBlocking {
        val pager = Pager()
        val songs = FavouriteSongs(pager, this)
        songs.loader.loadsAll = true
        settle()
        songs.close()
        pager.answers[0].complete(page(song("1", "rock")))
        settle()
        assertEquals(emptyList<String>(), songs.ids)
        assertEquals(1, pager.answers.size)
        assertTrue(pager.uniffiIsDestroyed)
    }
}
