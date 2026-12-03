package com.nichokas.sdat.core

import uniffi.tonearm_ffi.AlbumSort
import uniffi.tonearm_ffi.ArtistSort
import uniffi.tonearm_ffi.PlaylistSort
import uniffi.tonearm_ffi.SortDirection
import uniffi.tonearm_ffi.TrackSort

data class Sort<K>(val by: K, val direction: SortDirection)

/** The kind of values a list is sorted by, and the direction to start with. */
enum class SortValues(val first: SortDirection, private val ascending: String, private val descending: String) {
    Text(SortDirection.ASCENDING, "A to Z", "Z to A"),
    Date(SortDirection.DESCENDING, "Oldest first", "Newest first"),
    Length(SortDirection.ASCENDING, "Shortest first", "Longest first");

    fun label(direction: SortDirection) = if (direction == SortDirection.ASCENDING) ascending else descending
}

/** A row of a sort menu. */
data class SortChoice<K>(val by: K, val label: String, val values: SortValues) {
    /** The sort after a tap on this row: a list already sorted by it turns round. */
    fun picked(current: Sort<K>?): Sort<K> = when {
        current?.by != by -> Sort(by, values.first)
        current.direction == SortDirection.ASCENDING -> Sort(by, SortDirection.DESCENDING)
        else -> Sort(by, SortDirection.ASCENDING)
    }
}

/** How a collection list can be sorted. TIDAL already lists it by the first of [choices]. [key] is where the device keeps the user's. */
class CollectionSorting<K : Enum<K>>(val key: String, val choices: List<SortChoice<K>>) {
    private val default = choices.first().picked(null)

    /** What to ask TIDAL for; null for the order it lists by itself. */
    fun request(sort: Sort<K>): Sort<K>? = sort.takeIf { it != default }

    fun save(sort: Sort<K>): String = "${sort.by.name} ${sort.direction.name}"

    /** The default when nothing was [saved], or nothing this version knows. */
    fun restore(saved: String?): Sort<K> =
        choices.flatMap { c -> SortDirection.entries.map { Sort(c.by, it) } }.firstOrNull { save(it) == saved } ?: default
}

/** For favourite songs, and for playlists beside their own order. */
val songChoices = listOf(
    SortChoice(TrackSort.ADDED_AT, "Date added", SortValues.Date),
    SortChoice(TrackSort.TITLE, "Title", SortValues.Text),
    SortChoice(TrackSort.ARTIST, "Artist", SortValues.Text),
    SortChoice(TrackSort.ALBUM, "Album", SortValues.Text),
    SortChoice(TrackSort.DURATION, "Duration", SortValues.Length),
)

val songSorting = CollectionSorting("sort.tracks", songChoices)

val albumSorting = CollectionSorting(
    "sort.albums",
    listOf(
        SortChoice(AlbumSort.ADDED_AT, "Date added", SortValues.Date),
        SortChoice(AlbumSort.TITLE, "Title", SortValues.Text),
        SortChoice(AlbumSort.ARTIST, "Artist", SortValues.Text),
        SortChoice(AlbumSort.RELEASE_DATE, "Release date", SortValues.Date),
    ),
)

val artistSorting = CollectionSorting(
    "sort.artists",
    listOf(
        SortChoice(ArtistSort.ADDED_AT, "Date added", SortValues.Date),
        SortChoice(ArtistSort.NAME, "Name", SortValues.Text),
    ),
)

val playlistSorting = CollectionSorting(
    "sort.playlists",
    listOf(
        SortChoice(PlaylistSort.ADDED_AT, "Date added", SortValues.Date),
        SortChoice(PlaylistSort.NAME, "Name", SortValues.Text),
        SortChoice(PlaylistSort.LAST_MODIFIED_AT, "Last modified", SortValues.Date),
    ),
)
