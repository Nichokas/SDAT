package com.nichokas.sdat.core

import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.coroutines.cancellation.CancellationException
import uniffi.tonearm_ffi.OwnPlaylist
import uniffi.tonearm_ffi.Playlist
import uniffi.tonearm_ffi.createPlaylist
import uniffi.tonearm_ffi.deletePlaylist
import uniffi.tonearm_ffi.ownPlaylists
import uniffi.tonearm_ffi.updatePlaylist

/** The playlists the user can edit, owned or joined. Their pages offer removing tracks; owned ones also say "My playlist" and hide the favourite button. */
object OwnPlaylists {
    private var fetched by mutableStateOf(emptyList<OwnPlaylist>())
    private var loaded = false

    var changes by mutableStateOf(PlaylistChanges())
        private set
    val list by derivedStateOf { changes.own(fetched) }

    /** Changes on sign-out, so a request from the previous session never fills the next one's lists. */
    var session = 0
        private set

    fun contains(id: String) = list.any { it.id == id }

    fun owns(id: String) = list.any { it.id == id && it.owned }

    suspend fun load(force: Boolean = false) {
        if (loaded && !force) return
        val asked = session
        try {
            val fresh = ownPlaylists()
            if (asked != session) return
            fetched = fresh
            loaded = true
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
        }
    }

    suspend fun create(
        details: PlaylistDetails,
        request: suspend (name: String, description: String) -> OwnPlaylist = ::createPlaylist,
    ): OwnPlaylist {
        val description = details.description.trim()
        val made = inSession { request(details.name, description) }
        changes = changes.created(
            Playlist(
                id = made.id,
                title = made.name,
                description = description,
                isMix = false,
                creator = null,
                coverUrl = null,
                coverUrlLarge = null,
                trackCount = 0u,
                durationSecs = 0u,
                updatedAt = null,
            ),
        )
        return made
    }

    /** Without a [description], TIDAL keeps the one it has. */
    suspend fun update(
        id: String,
        name: String,
        description: String?,
        request: suspend (id: String, name: String, description: String?) -> Unit = ::updatePlaylist,
    ) {
        inSession { request(id, name, description) }
        changes = changes.edited(id, name.trim(), description)
    }

    suspend fun delete(id: String, request: suspend (id: String) -> Unit = ::deletePlaylist) {
        inSession { request(id) }
        changes = changes.deleted(id)
        Recents.remove(LocalRecent.Kind.Playlist, id)
    }

    /** Runs [request] for the session that [asked]. Once that session is over, the request and its answer are dropped. */
    suspend fun <T> inSession(asked: Int = session, request: suspend () -> T): T {
        if (asked != session) throw CancellationException("Signed out.")
        val answer = runCatching { request() }
        if (asked != session) throw CancellationException("Signed out.")
        return answer.getOrThrow()
    }

    fun clear() {
        session++
        fetched = emptyList()
        loaded = false
        changes = PlaylistChanges()
    }
}
