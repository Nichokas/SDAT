package com.nichokas.sdat.ui

import android.content.Intent
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import com.nichokas.sdat.core.Chrome
import com.nichokas.sdat.core.Favs
import com.nichokas.sdat.core.InviteAction
import com.nichokas.sdat.core.JoinState
import com.nichokas.sdat.core.NOT_A_LINK
import com.nichokas.sdat.core.OwnPlaylists
import com.nichokas.sdat.core.PageLoad
import com.nichokas.sdat.core.Route
import com.nichokas.sdat.core.avatarInitial
import com.nichokas.sdat.core.avatarTone
import com.nichokas.sdat.core.collabMessage
import com.nichokas.sdat.core.collaboratorName
import com.nichokas.sdat.core.collaboratorSubtitle
import com.nichokas.sdat.core.friendlyMessage
import com.nichokas.sdat.core.joinInput
import com.nichokas.sdat.core.playlistSummary
import com.nichokas.sdat.core.previewFooter
import com.nichokas.sdat.core.previewSubtitle
import com.nichokas.sdat.ui.kit.BottomSheet
import com.nichokas.sdat.ui.kit.Button
import com.nichokas.sdat.ui.kit.ButtonSize
import com.nichokas.sdat.ui.kit.Emphasis
import com.nichokas.sdat.ui.kit.GroupedFooter
import com.nichokas.sdat.ui.kit.GroupedList
import com.nichokas.sdat.ui.kit.IconButton
import com.nichokas.sdat.ui.kit.ListRow
import com.nichokas.sdat.ui.kit.SdatTheme
import com.nichokas.sdat.ui.kit.SdatType
import com.nichokas.sdat.ui.kit.SectionTitle
import com.nichokas.sdat.ui.kit.TextField
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.launch
import uniffi.tonearm_ffi.Playlist
import uniffi.tonearm_ffi.PlaylistCollaborator
import uniffi.tonearm_ffi.PlaylistInvite
import uniffi.tonearm_ffi.PlaylistInvitePreview
import uniffi.tonearm_ffi.createPlaylistInvite
import uniffi.tonearm_ffi.joinPlaylist
import uniffi.tonearm_ffi.parseInviteLink
import uniffi.tonearm_ffi.playlist
import uniffi.tonearm_ffi.playlistCollaborators
import uniffi.tonearm_ffi.playlistInvitePreview

/** Shares an invitation to [playlist] and lists who can edit it. */
@Composable
fun CollaboratorsSheet(playlist: Playlist, onDismiss: () -> Unit) {
    val colors = SdatTheme.colors
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var invite by remember { mutableStateOf<InviteAction>(InviteAction.Idle) }
    var attempt by remember { mutableIntStateOf(0) }
    var people by remember { mutableStateOf<PageLoad<List<PlaylistCollaborator>>>(PageLoad.Loading) }
    LaunchedEffect(playlist.id, attempt) {
        people = PageLoad.Loading
        people = try {
            PageLoad.Ready(playlistCollaborators(playlist.id))
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            PageLoad.Failed(friendlyMessage(e))
        }
    }
    // Created on first use and kept, so the shared link and the QR code are one invitation.
    var created by remember { mutableStateOf<PlaylistInvite?>(null) }
    var showQr by remember { mutableStateOf(false) }
    val withInvite = { then: (PlaylistInvite) -> Unit ->
        created?.let(then) ?: run {
            invite = InviteAction.Creating
            scope.launch {
                try {
                    val new = createPlaylistInvite(playlist.id)
                    created = new
                    invite = InviteAction.Idle
                    then(new)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    invite = InviteAction.Failed(friendlyMessage(e))
                }
            }
        }
        Unit
    }
    val share = {
        withInvite { invitation ->
            val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, invitation.link)
            context.startActivity(Intent.createChooser(send, null))
        }
    }
    BottomSheet(onDismissRequest = onDismiss, title = "Collaborators") {
        SheetColumn {
            Row(Modifier.padding(start = 4.dp, end = 4.dp, bottom = 12.dp), horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
                Cover(playlist.coverUrlLarge ?: playlist.coverUrl, 52.dp)
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text("Collaborators", style = SdatType.title3, fontWeight = FontWeight.SemiBold)
                    Text(playlistSummary(playlist.title, playlist.trackCount), style = SdatType.subheadline, color = colors.secondaryContent, maxLines = 1)
                }
            }
            GroupedList {
                ListRow(
                    "Share invitation link",
                    titleColor = colors.accent,
                    showTopSeparator = false,
                    enabled = invite != InviteAction.Creating,
                    showDisclosure = false,
                    leading = { SdatIcon("square.and.arrow.up", null, size = 22.dp, tint = colors.accent) },
                    trailing = if (invite == InviteAction.Creating) ({ Spinner() }) else null,
                    onClick = share,
                )
                if (!showQr) {
                    ListRow(
                        "Show QR code",
                        subtitle = "Scan it with SDAT on another device",
                        titleColor = colors.accent,
                        enabled = invite != InviteAction.Creating,
                        showDisclosure = false,
                        leading = { SdatIcon("qrcode", null, size = 22.dp, tint = colors.accent) },
                        onClick = { withInvite { showQr = true } },
                    )
                }
                (invite as? InviteAction.Failed)?.let { ListRow(it.message, titleColor = colors.destructive) }
            }
            created?.takeIf { showQr }?.let {
                Box(Modifier.fillMaxWidth().padding(top = 16.dp), contentAlignment = Alignment.Center) { QrCode(it.sdatLink) }
            }
            GroupedFooter("Anyone with the link can add and remove tracks. People who join stay when the link expires.")
            SectionTitle("People")
            GroupedList {
                when (val state = people) {
                    PageLoad.Loading -> Box(Modifier.fillMaxWidth().padding(vertical = 20.dp), contentAlignment = Alignment.Center) { Spinner() }
                    is PageLoad.Failed -> {
                        ListRow(state.message, titleColor = colors.destructive, showTopSeparator = false)
                        ListRow("Try again", titleColor = colors.accent, showDisclosure = false, onClick = { attempt++ })
                    }
                    is PageLoad.Ready -> state.value.forEachIndexed { i, person ->
                        ListRow(
                            collaboratorName(person),
                            subtitle = collaboratorSubtitle(person),
                            showTopSeparator = i > 0,
                            leading = { CollaboratorAvatar(person) },
                        )
                    }
                }
            }
        }
    }
}

/** Joins someone else's playlist from the invitation link pasted into the field, or opened as [link]. */
@Composable
fun JoinPlaylistSheet(link: String = "", onDismiss: () -> Unit) {
    val colors = SdatTheme.colors
    var text by rememberSaveable { mutableStateOf(link) }
    var state by remember { mutableStateOf(joinInput(text, parseInviteLink(text), JoinState.Empty)) }
    val loading = state as? JoinState.Loading
    LaunchedEffect(loading) {
        if (loading == null) return@LaunchedEffect
        state = try {
            JoinState.Preview(loading.link, playlistInvitePreview(loading.link.code))
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            JoinState.Failed(loading.link, collabMessage(e))
        }
    }
    val invited = when (val s = state) {
        is JoinState.Preview -> s.preview
        is JoinState.Joining -> s.preview
        else -> null
    }
    var cover by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(invited?.playlistId) {
        cover = null
        cover = invited?.let { playlistCover(it.playlistId) }
    }
    val edit = { new: String ->
        if (state !is JoinState.Joining) {
            text = new
            state = joinInput(new, parseInviteLink(new), state)
        }
    }
    val join = {
        (state as? JoinState.Preview)?.let { current ->
            state = JoinState.Joining(current.link, current.preview)
            // Outlives the sheet: a join that was started always ends in the refreshed collection.
            Chrome.actionScope.launch {
                try {
                    joinPlaylist(current.preview.inviteId, current.preview.playlistId)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    state = current.copy(error = collabMessage(e))
                    return@launch
                }
                Favs.forget()
                OwnPlaylists.load(force = true)
                onDismiss()
                // Joined from a link opened over the player, the playlist would open behind it.
                Chrome.showPlayer = false
                Chrome.push(Route.Playlist(current.preview.playlistId))
                Chrome.flash("Joined ${current.preview.name}")
            }
        }
        Unit
    }
    BottomSheet(onDismissRequest = onDismiss, title = "Join playlist") {
        SheetColumn {
            Text("Join playlist", Modifier.padding(start = 4.dp, bottom = 16.dp), style = SdatType.title3, fontWeight = FontWeight.SemiBold)
            Text("Invitation link", Modifier.padding(start = 4.dp, bottom = 6.dp), style = SdatType.footnote, color = colors.secondaryContent)
            GroupedList {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    TextField(
                        value = text,
                        onValueChange = edit,
                        modifier = Modifier.weight(1f),
                        placeholder = "Paste the link here",
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Done),
                        keyboardActions = KeyboardActions(onDone = { join() }),
                    )
                    if (text.isNotEmpty() && state !is JoinState.Joining) {
                        IconButton({ edit("") }) { SdatIcon("xmark", "Clear", size = 18.dp, tint = colors.secondaryContent) }
                    }
                }
            }
            when (val s = state) {
                JoinState.Empty -> GroupedFooter("Paste the invitation link someone shared with you.")
                is JoinState.Invalid -> Problem(NOT_A_LINK)
                is JoinState.Loading -> Box(Modifier.fillMaxWidth().padding(vertical = 24.dp), contentAlignment = Alignment.Center) { Spinner() }
                is JoinState.Failed -> {
                    Problem(s.message)
                    GroupedList(Modifier.padding(top = 12.dp)) {
                        ListRow("Try again", titleColor = colors.accent, showTopSeparator = false, showDisclosure = false, onClick = { state = JoinState.Loading(s.link) })
                    }
                }
                is JoinState.Preview -> Invited(s.preview, cover, s.error)
                is JoinState.Joining -> Invited(s.preview, cover, null)
            }
            Button(
                join,
                Modifier.fillMaxWidth().padding(top = 16.dp),
                enabled = state is JoinState.Preview,
                emphasis = Emphasis.Prominent,
                size = ButtonSize.Large,
            ) {
                if (state is JoinState.Joining) Spinner(colors.onInverse) else Text("Join")
            }
        }
    }
}

@Composable
private fun Invited(preview: PlaylistInvitePreview, cover: String?, error: String?) {
    GroupedList(Modifier.padding(top = 16.dp)) {
        ListRow(
            preview.name,
            subtitle = previewSubtitle(preview),
            showTopSeparator = false,
            leading = { Cover(cover, 52.dp) },
        )
    }
    GroupedFooter(previewFooter(preview))
    error?.let { Problem(it) }
}

@Composable
private fun Problem(message: String) {
    ErrorBanner(message, Modifier.padding(start = 16.dp, end = 16.dp, top = 12.dp))
}

@Composable
private fun Spinner(color: Color = SdatTheme.colors.secondaryContent) {
    CircularProgressIndicator(Modifier.size(20.dp), color = color, strokeWidth = 2.dp)
}

@Composable
private fun CollaboratorAvatar(person: PlaylistCollaborator) {
    Box(Modifier.size(40.dp).clip(CircleShape).background(Color(avatarTone(person.id))), contentAlignment = Alignment.Center) {
        Text(avatarInitial(collaboratorName(person)), style = SdatType.headline, color = Color.White)
    }
}

/** The playlist's own cover for the preview card; a playlist the user can't open yet just keeps the placeholder. */
private suspend fun playlistCover(id: String): String? = try {
    playlist(id).let { it.coverUrlLarge ?: it.coverUrl }
} catch (e: CancellationException) {
    throw e
} catch (_: Exception) {
    null
}
