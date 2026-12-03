package com.nichokas.sdat.core

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineScope
import uniffi.tonearm_ffi.FavouriteTrack
import uniffi.tonearm_ffi.FavouriteTracksPager
import uniffi.tonearm_ffi.GenreCount
import uniffi.tonearm_ffi.Track

/** The favourite songs in one order, and the genres of the ones loaded so far. */
class FavouriteSongs(pager: FavouriteTracksPager, scope: CoroutineScope = loadScope) : AutoCloseable {
    var genres by mutableStateOf(emptyList<GenreCount>())
        private set

    val loader = PagedLoader(scope, pager) {
        // A page whose songs are all unavailable is empty, and more can follow it.
        var tracks: List<FavouriteTrack>?
        do tracks = pager.nextPage()?.also { genres = it.genres }?.tracks while (tracks?.isEmpty() == true)
        tracks
    }

    override fun close() = loader.close()
}

/** A song belongs under every genre it has. */
fun List<FavouriteTrack>.ofGenre(genre: GenreCount?): List<Track> =
    filter { genre == null || genre.id in it.genreIds }.map { it.track }

private const val GENRE_CHIPS = 12

/** The most common genres, behind the [chosen] one: its count may not be among them, and it must stay in reach. */
fun genreChips(genres: List<GenreCount>, chosen: GenreCount?): List<GenreCount> =
    listOfNotNull(chosen) + genres.filterNot { it.id == chosen?.id }.take(GENRE_CHIPS - if (chosen == null) 0 else 1)
