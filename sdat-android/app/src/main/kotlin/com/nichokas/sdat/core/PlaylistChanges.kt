package com.nichokas.sdat.core

import uniffi.tonearm_ffi.OwnPlaylist
import uniffi.tonearm_ffi.Playlist

/** What the menu of a playlist's page can do to the playlist. */
enum class PlaylistAction { Reorder, Collaborators, EditDetails, Delete }

/** [editable] is a playlist the user owns or joined; [owned] is only the former. */
fun playlistActions(isMix: Boolean, editable: Boolean, owned: Boolean): List<PlaylistAction> = when {
    isMix || !editable -> emptyList()
    owned -> PlaylistAction.entries
    else -> listOf(PlaylistAction.Reorder, PlaylistAction.Collaborators)
}

/** What this session did to the user's playlists, shown over the lists TIDAL answered before it. */
data class PlaylistChanges(
    private val created: List<Playlist> = emptyList(),
    private val edited: Map<String, Edit> = emptyMap(),
    private val deleted: Set<String> = emptySet(),
) {
    /** Without a [description], it is still the one TIDAL has. */
    data class Edit(val name: String, val description: String?)

    fun created(playlist: Playlist) = copy(created = listOf(playlist) + created)

    fun edited(id: String, name: String, description: String?) =
        copy(edited = edited + (id to Edit(name, description ?: edited[id]?.description)))

    fun deleted(id: String) = copy(deleted = deleted + id)

    fun isDeleted(id: String) = id in deleted

    fun name(id: String, known: String): String = edited[id]?.name ?: known

    fun apply(playlist: Playlist): Playlist {
        val edit = edited[playlist.id] ?: return playlist
        return playlist.copy(title = edit.name, description = edit.description ?: playlist.description)
    }

    /** Any list of playlists. */
    fun apply(list: List<Playlist>): List<Playlist> = list.filterNot { isDeleted(it.id) }.map(::apply)

    /** The collection's playlists, the new ones first. */
    fun collection(list: List<Playlist>): List<Playlist> {
        val known = list.mapTo(HashSet()) { it.id }
        return apply(created.filterNot { it.id in known } + list)
    }

    /** The playlists the user can edit, the new ones first. */
    fun own(list: List<OwnPlaylist>): List<OwnPlaylist> {
        val known = list.mapTo(HashSet()) { it.id }
        val new = created.filterNot { it.id in known }.map { OwnPlaylist(it.id, it.title, trackCount = 0, owned = true) }
        return (new + list).filterNot { isDeleted(it.id) }.map { it.copy(name = name(it.id, it.name)) }
    }
}
