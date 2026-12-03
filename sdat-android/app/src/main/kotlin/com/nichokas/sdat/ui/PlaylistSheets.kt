package com.nichokas.sdat.ui

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import com.nichokas.sdat.core.Chrome
import com.nichokas.sdat.core.OwnPlaylists
import com.nichokas.sdat.core.PlaylistDetails
import com.nichokas.sdat.core.PlaylistForm
import com.nichokas.sdat.core.Route
import com.nichokas.sdat.core.playlistMessage
import com.nichokas.sdat.ui.kit.AlertButton
import com.nichokas.sdat.ui.kit.AlertButtonLayout
import com.nichokas.sdat.ui.kit.AlertButtonRole
import com.nichokas.sdat.ui.kit.AlertDialog
import com.nichokas.sdat.ui.kit.BottomSheet
import com.nichokas.sdat.ui.kit.Button
import com.nichokas.sdat.ui.kit.ButtonSize
import com.nichokas.sdat.ui.kit.Emphasis
import com.nichokas.sdat.ui.kit.GroupedList
import com.nichokas.sdat.ui.kit.SdatTheme
import com.nichokas.sdat.ui.kit.SdatType
import com.nichokas.sdat.ui.kit.TextField
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.launch
import uniffi.tonearm_ffi.OwnPlaylist
import uniffi.tonearm_ffi.Playlist

/** Creates a playlist, called [name] to start with, and hands it to [onCreated]. */
@Composable
fun NewPlaylistSheet(name: String = "", onDismiss: () -> Unit, onCreated: (OwnPlaylist) -> Unit) {
    val form = remember {
        PlaylistForm(PlaylistDetails(name.trim()), Chrome.actionScope) { details, _ ->
            val made = OwnPlaylists.create(details)
            onDismiss()
            onCreated(made)
        }
    }
    PlaylistFormSheet("New playlist", "Create", form, onDismiss)
}

@Composable
fun EditPlaylistSheet(playlist: Playlist, onDismiss: () -> Unit) {
    val form = remember {
        PlaylistForm(PlaylistDetails(playlist.title, playlist.description), Chrome.actionScope) { details, newDescription ->
            OwnPlaylists.update(playlist.id, details.name, newDescription)
            onDismiss()
        }
    }
    PlaylistFormSheet("Edit details", "Save", form, onDismiss)
}

@Composable
internal fun PlaylistFormSheet(title: String, action: String, form: PlaylistForm, onDismiss: () -> Unit) {
    val colors = SdatTheme.colors
    val details = form.details
    BottomSheet(onDismissRequest = onDismiss, title = title, locked = form.saving) {
        SheetColumn {
            Text(title, Modifier.padding(start = 4.dp, bottom = 16.dp), style = SdatType.title3, fontWeight = FontWeight.SemiBold)
            Caption("Name")
            GroupedList {
                TextField(
                    value = details.name,
                    onValueChange = { form.edit(details.copy(name = it)) },
                    placeholder = "My playlist",
                    keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences, imeAction = ImeAction.Done),
                    keyboardActions = KeyboardActions(onDone = { form.submit() }),
                )
            }
            Caption("Description", Modifier.padding(top = 12.dp))
            GroupedList {
                TextField(
                    value = details.description,
                    onValueChange = { form.edit(details.copy(description = it)) },
                    modifier = Modifier.heightIn(max = 160.dp),
                    placeholder = "Optional",
                    singleLine = false,
                    keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
                )
            }
            form.error?.let { ErrorBanner(it, Modifier.padding(start = 16.dp, end = 16.dp, top = 12.dp)) }
            Button(
                { form.submit() },
                Modifier.fillMaxWidth().padding(vertical = 16.dp),
                enabled = form.canSave,
                emphasis = Emphasis.Prominent,
                size = ButtonSize.Large,
            ) {
                if (form.saving) CircularProgressIndicator(Modifier.size(20.dp), color = colors.onInverse, strokeWidth = 2.dp) else Text(action)
            }
        }
    }
}

@Composable
private fun Caption(text: String, modifier: Modifier = Modifier) {
    Text(text, modifier.padding(start = 4.dp, bottom = 6.dp), style = SdatType.footnote, color = SdatTheme.colors.secondaryContent)
}

/** Asks before deleting [playlist], then leaves its pages. */
@Composable
fun DeletePlaylistDialog(playlist: Playlist, onDismiss: () -> Unit) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = "Delete “${playlist.title}”?",
        message = "This deletes the playlist from TIDAL. You can't undo it.",
        buttonLayout = AlertButtonLayout.Stacked,
        buttons = listOf(
            AlertButton("Delete playlist", { onDismiss(); delete(playlist) }, AlertButtonRole.Destructive),
            AlertButton("Cancel", onDismiss, AlertButtonRole.Cancel),
        ),
    )
}

private fun delete(playlist: Playlist) {
    Chrome.actionScope.launch {
        try {
            OwnPlaylists.delete(playlist.id)
            Chrome.leave(Route.Playlist(playlist.id))
            Chrome.flash("Deleted ${playlist.title}")
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            Chrome.flash(playlistMessage(e))
        }
    }
}
