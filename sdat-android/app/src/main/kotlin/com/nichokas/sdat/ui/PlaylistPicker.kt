package com.nichokas.sdat.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nichokas.sdat.core.Chrome
import com.nichokas.sdat.core.OwnPlaylists
import com.nichokas.sdat.core.friendlyMessage
import com.nichokas.sdat.core.nameMatches
import com.nichokas.sdat.ui.kit.BottomSheet
import com.nichokas.sdat.ui.kit.SdatTheme
import com.nichokas.sdat.ui.kit.SdatType
import com.nichokas.sdat.ui.kit.SearchBar
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.launch
import uniffi.tonearm_ffi.OwnPlaylist
import uniffi.tonearm_ffi.Track
import uniffi.tonearm_ffi.addToPlaylist

/** iOS PlaylistPicker: the user's own playlists, freshly loaded; picking one, or making a new one, adds [track] to it. */
@Composable
fun PlaylistPicker(track: Track, onDismiss: () -> Unit) {
    var loaded by remember { mutableStateOf(false) }
    var query by remember { mutableStateOf(TextFieldValue()) }
    var searching by remember { mutableStateOf(false) }
    var showNew by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        OwnPlaylists.load(force = true)
        loaded = true
    }
    val add = { p: OwnPlaylist ->
        onDismiss()
        addTo(p, track)
    }
    BottomSheet(onDismissRequest = onDismiss, title = "Add to Playlist") {
        val list = OwnPlaylists.list
        val found = remember(list, query.text) { list.filter { nameMatches(it.name, query.text) } }
        SearchBar(
            query = query,
            onQueryChange = { query = it },
            active = searching,
            onActiveChange = { searching = it },
            onClose = { query = TextFieldValue(); searching = false },
            placeholder = "Search your playlists",
            closeContentDescription = "Cancel",
            modifier = Modifier.padding(horizontal = 20.dp, vertical = 8.dp),
        )
        LazyColumn(Modifier.fillMaxWidth(), contentPadding = WindowInsets.navigationBars.asPaddingValues()) {
            item(key = "new") {
                PickerRow({ showNew = true }) {
                    SdatIcon("plus", null, size = 22.dp, tint = SdatTheme.colors.accent)
                    Text("New playlist", style = SdatType.body, color = SdatTheme.colors.accent, modifier = Modifier.padding(start = 12.dp))
                }
            }
            items(found, key = { it.id }) { p ->
                PickerRow({ add(p) }) {
                    Text(p.name, style = SdatType.body, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                    Text("${p.trackCount}", style = SdatType.body, color = SdatTheme.colors.secondaryContent, modifier = Modifier.padding(start = 12.dp))
                }
            }
            when {
                found.isNotEmpty() -> {}
                list.isNotEmpty() -> item(key = "none") { Unavailable("magnifyingglass", "No Results for “${query.text.trim()}”") }
                loaded -> item(key = "none") { Unavailable("music.note.list", "No playlists") }
                else -> item(key = "loading") {
                    Box(Modifier.fillMaxWidth().padding(32.dp), contentAlignment = Alignment.Center) {
                        CircularProgressIndicator(color = SdatTheme.colors.secondaryContent)
                    }
                }
            }
        }
    }
    if (showNew) NewPlaylistSheet(query.text, onDismiss = { showNew = false }, onCreated = add)
}

@Composable
private fun PickerRow(onClick: () -> Unit, content: @Composable RowScope.() -> Unit) {
    Row(
        Modifier.fillMaxWidth().clickable(role = Role.Button, onClick = onClick).padding(horizontal = 20.dp, vertical = 14.dp),
        verticalAlignment = Alignment.CenterVertically,
        content = content,
    )
    HorizontalDivider(Modifier.padding(start = 20.dp), color = SdatTheme.colors.separator)
}

private fun addTo(playlist: OwnPlaylist, track: Track) {
    Chrome.actionScope.launch {
        try {
            addToPlaylist(playlist.id, track.id)
            Chrome.flash("Added to ${playlist.name}")
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            Chrome.flash(friendlyMessage(e))
        }
    }
}
