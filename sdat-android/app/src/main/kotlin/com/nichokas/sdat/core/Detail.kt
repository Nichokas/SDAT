package com.nichokas.sdat.core

import uniffi.tonearm_ffi.ArtistOverview
import uniffi.tonearm_ffi.FavouriteKind

/** What a detail page shows while it loads its data. */
sealed interface PageLoad<out T> {
    data object Loading : PageLoad<Nothing>
    data class Failed(val message: String) : PageLoad<Nothing>
    data class Ready<T>(val value: T) : PageLoad<T>
}

const val TIMED_OUT = "The request timed out."

/** "2021" from TIDAL's "2021-03-05". */
fun year(releaseDate: String?): String? = releaseDate?.take(4)

/** "Artist · 2021", leaving out whichever part is missing. */
fun joinDot(vararg parts: String?): String = parts.filterNotNull().joinToString(" · ")

/** Four distinct album covers for a playlist's 2x2 artwork, or none so the playlist's own cover shows. */
fun mosaicCovers(covers: List<String?>): List<String> {
    val distinct = covers.filterNotNull().distinct().take(4)
    return if (distinct.size == 4) distinct else emptyList()
}

/** The user's own playlists get no favourite button: they are already in the collection. */
fun playlistFavourite(isMix: Boolean, own: Boolean): FavouriteKind? = when {
    own -> null
    isMix -> FavouriteKind.MIX
    else -> FavouriteKind.PLAYLIST
}

/**
 * Pulls pages from [next] into [onPage] until one is missing, or [cap] items are in, counting the [loaded] ones.
 * Empty pages can precede more songs. At exactly [cap], check whether another song exists before allowing reorder.
 */
suspend fun <T> pageThrough(loaded: Int, cap: Int, next: suspend () -> List<T>?, onPage: (List<T>) -> Unit): Boolean {
    var remaining = cap - loaded
    while (remaining >= 0) {
        val page = next() ?: return true
        if (page.size > remaining) {
            if (remaining > 0) onPage(page.take(remaining))
            return false
        }
        onPage(page)
        remaining -= page.size
    }
    return false
}

/** In-memory artist data so artist pages open instantly, from a cached overview or the row that was tapped. */
object ArtistCache {
    private const val OVERVIEW_TTL_MS = 5L * 60_000L

    data class Hint(val name: String, val picture: String?)

    val overviews = mutableMapOf<String, ArtistOverview>()
    private val fetchedAt = mutableMapOf<String, Long>()
    val hints = mutableMapOf<String, Hint>()

    fun overview(id: String): ArtistOverview? = overviews[id]

    fun putOverview(id: String, overview: ArtistOverview, nowMs: Long = System.currentTimeMillis()) {
        overviews[id] = overview
        fetchedAt[id] = nowMs
    }

    fun isFresh(id: String, nowMs: Long = System.currentTimeMillis()): Boolean {
        val ts = fetchedAt[id] ?: return false
        return id in overviews && nowMs - ts in 0 until OVERVIEW_TTL_MS
    }

    fun hint(id: String, name: String, picture: String?) { hints[id] = Hint(name, picture) }

    fun clear() {
        overviews.clear()
        fetchedAt.clear()
        hints.clear()
    }
}
