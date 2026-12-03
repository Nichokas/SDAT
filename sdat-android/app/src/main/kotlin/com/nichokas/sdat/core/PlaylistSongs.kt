package com.nichokas.sdat.core

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import uniffi.tonearm_ffi.Track

/** Puts one song just before another, or last without [before]. Item IDs name them, as a playlist can have a track twice. */
data class SongMove(val trackId: String, val itemId: String, val before: String?)

/** A playlist's songs: [saved] is what TIDAL has, [pending] the moves it has not accepted yet, oldest first. */
data class PlaylistSongs(val saved: List<Track> = emptyList(), val pending: List<SongMove> = emptyList()) {
    /** What the page lists. */
    val shown: List<Track> = pending.fold(saved) { songs, move -> songs.after(move) }

    /** The move that takes row [from] to row [to]; null when it changes nothing. */
    fun move(from: Int, to: Int): SongMove? {
        val song = shown.getOrNull(from) ?: return null
        val itemId = song.playlistItemId ?: return null
        if (from == to || to !in shown.indices) return null
        val rest = shown.filterIndexed { i, _ -> i != from }
        // TIDAL can't be told to put it before a row without an item ID, so it goes before the next row with one.
        val move = SongMove(song.id, itemId, rest.drop(to).firstNotNullOfOrNull { it.playlistItemId })
        return move.takeIf { shown.after(it) != shown }
    }

    fun moved(move: SongMove) = copy(pending = pending + move)

    fun accepted(move: SongMove) = PlaylistSongs(saved.after(move), pending - move)

    /** Drops the later moves too: they were made on an order TIDAL never had. */
    fun refused() = PlaylistSongs(saved)

    fun loaded(page: List<Track>) = copy(saved = saved + page)

    fun removed(itemId: String) =
        PlaylistSongs(saved.filterNot { it.playlistItemId == itemId }, pending.filterNot { it.itemId == itemId })
}

/** Changes nothing when either song is gone. */
private fun List<Track>.after(move: SongMove): List<Track> {
    val song = firstOrNull { it.playlistItemId == move.itemId } ?: return this
    val rest = filterNot { it.playlistItemId == move.itemId }
    val at = if (move.before == null) rest.size else rest.indexOfFirst { it.playlistItemId == move.before }
    return if (at < 0) this else rest.subList(0, at) + song + rest.subList(at, rest.size)
}

/** Moves songs on screen at once, and tells TIDAL about one move at a time, in order. */
class SongMover(
    private val scope: CoroutineScope,
    private val send: suspend (SongMove) -> Unit,
    /** The songs TIDAL has now, or null when it can't say. */
    private val reload: suspend () -> List<Track>?,
    private val onRefused: (message: String) -> Unit,
    /** Held until every move is sent. */
    private val sending: Mutex = Mutex(),
) {
    var songs by mutableStateOf(PlaylistSongs())

    /** From a refused move until TIDAL says what it has: a drag would go by an order it may not have. */
    var stale by mutableStateOf(false)
        private set
    private var worker: Job? = null

    /** False when it changes nothing. */
    fun move(from: Int, to: Int): Boolean {
        if (stale) return false
        val move = songs.move(from, to) ?: return false
        songs = songs.moved(move)
        if (worker?.isActive != true) worker = scope.launch { sending.withLock { sendPending() } }
        return true
    }

    private suspend fun sendPending() {
        while (true) {
            val move = songs.pending.firstOrNull() ?: return
            try {
                send(move)
                songs = songs.accepted(move)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                songs = songs.refused()
                stale = true
                onRefused(playlistMessage(e))
                // A request that failed may still have moved the song.
                reload()?.let {
                    songs = PlaylistSongs(it)
                    stale = false
                }
            }
        }
    }
}
