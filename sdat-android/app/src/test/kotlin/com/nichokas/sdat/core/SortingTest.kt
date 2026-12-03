package com.nichokas.sdat.core

import android.app.Application
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import uniffi.tonearm_ffi.AlbumSort
import uniffi.tonearm_ffi.ArtistSort
import uniffi.tonearm_ffi.PlaylistSort
import uniffi.tonearm_ffi.SortDirection.ASCENDING
import uniffi.tonearm_ffi.SortDirection.DESCENDING
import uniffi.tonearm_ffi.TrackSort

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], application = Application::class)
class SortingTest {
    private val context = RuntimeEnvironment.getApplication()

    private fun preferences() = Preferences(context, cacheLimitDefault = { 0u })

    private fun songs(by: TrackSort) = songChoices.single { it.by == by }

    @Test fun eachListOffersItsOwnChoices() {
        assertEquals(listOf("Date added", "Title", "Artist", "Album", "Duration"), songSorting.choices.map { it.label })
        assertEquals(listOf("Date added", "Title", "Artist", "Release date"), albumSorting.choices.map { it.label })
        assertEquals(listOf("Date added", "Name"), artistSorting.choices.map { it.label })
        assertEquals(listOf("Date added", "Name", "Last modified"), playlistSorting.choices.map { it.label })
    }

    @Test fun anotherChoiceStartsAtItsOwnEnd() {
        val byTitle = Sort(TrackSort.TITLE, DESCENDING)
        assertEquals(Sort(TrackSort.ARTIST, ASCENDING), songs(TrackSort.ARTIST).picked(byTitle))
        assertEquals(Sort(TrackSort.DURATION, ASCENDING), songs(TrackSort.DURATION).picked(byTitle))
        assertEquals(Sort(TrackSort.ADDED_AT, DESCENDING), songs(TrackSort.ADDED_AT).picked(byTitle))
        assertEquals(Sort(TrackSort.TITLE, ASCENDING), songs(TrackSort.TITLE).picked(null))
    }

    @Test fun theChosenOneAgainTurnsTheListRound() {
        val title = songs(TrackSort.TITLE)
        assertEquals(Sort(TrackSort.TITLE, DESCENDING), title.picked(Sort(TrackSort.TITLE, ASCENDING)))
        assertEquals(Sort(TrackSort.TITLE, ASCENDING), title.picked(Sort(TrackSort.TITLE, DESCENDING)))
    }

    @Test fun theMenuNamesTheDirection() {
        assertEquals("A to Z", SortValues.Text.label(ASCENDING))
        assertEquals("Newest first", SortValues.Date.label(DESCENDING))
        assertEquals("Longest first", SortValues.Length.label(DESCENDING))
    }

    @Test fun newestFirstIsNeverAskedFor() {
        val prefs = preferences()
        assertNull(songSorting.request(prefs.sort(songSorting)))
        assertNull(albumSorting.request(prefs.sort(albumSorting)))
        assertNull(artistSorting.request(prefs.sort(artistSorting)))
        assertNull(playlistSorting.request(prefs.sort(playlistSorting)))
        val oldest = songs(TrackSort.ADDED_AT).picked(prefs.sort(songSorting))
        assertEquals(Sort(TrackSort.ADDED_AT, ASCENDING), songSorting.request(oldest))
        assertNull(songSorting.request(songs(TrackSort.ADDED_AT).picked(oldest)))
    }

    @Test fun everyListKeepsItsSortOnThisDevice() {
        val prefs = preferences()
        prefs.setSort(albumSorting, Sort(AlbumSort.RELEASE_DATE, ASCENDING))
        prefs.setSort(playlistSorting, Sort(PlaylistSort.LAST_MODIFIED_AT, DESCENDING))
        prefs.setSort(songSorting, Sort(TrackSort.ARTIST, DESCENDING))
        for (p in listOf(prefs, preferences())) {
            assertEquals(Sort(AlbumSort.RELEASE_DATE, ASCENDING), p.sort(albumSorting))
            assertEquals(Sort(PlaylistSort.LAST_MODIFIED_AT, DESCENDING), p.sort(playlistSorting))
            assertEquals(Sort(TrackSort.ARTIST, DESCENDING), p.sort(songSorting))
            assertEquals(Sort(ArtistSort.ADDED_AT, DESCENDING), p.sort(artistSorting))
        }
        prefs.clear()
        assertEquals(Sort(TrackSort.ADDED_AT, DESCENDING), prefs.sort(songSorting))
    }

    @Test fun anUnknownSavedSortIsTheDefault() {
        for (saved in listOf("", "TITLE", "TITLE SIDEWAYS", "POPULARITY ASCENDING")) {
            assertEquals(Sort(TrackSort.ADDED_AT, DESCENDING), songSorting.restore(saved))
        }
    }
}
