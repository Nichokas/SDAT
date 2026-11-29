package com.nichokas.sdat.ui

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nichokas.sdat.core.Chrome
import com.nichokas.sdat.core.Route
import com.nichokas.sdat.core.SpotifyImporter
import com.nichokas.sdat.core.SpotifyImporter.Kind
import com.nichokas.sdat.core.SpotifyImporter.Outcome
import com.nichokas.sdat.core.SpotifyImporter.State
import com.nichokas.sdat.ui.kit.BottomSheet
import com.nichokas.sdat.ui.kit.GroupedFooter
import com.nichokas.sdat.ui.kit.GroupedList
import com.nichokas.sdat.ui.kit.ListRow
import com.nichokas.sdat.ui.kit.Raised
import com.nichokas.sdat.ui.kit.SdatTheme
import com.nichokas.sdat.ui.kit.SdatType
import com.nichokas.sdat.ui.kit.SectionTitle
import com.nichokas.sdat.ui.kit.TextField
import com.nichokas.sdat.ui.kit.capsule
import java.text.NumberFormat
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.tonearm_ffi.ImportProgress
import uniffi.tonearm_ffi.ImportStage
import uniffi.tonearm_ffi.isSpotifyPlaylistLink

/** The import sheet [SpotifyImporter.sheet] asks for, over the whole app. */
@Composable
fun SpotifyImportSheets() {
    val close = { SpotifyImporter.sheet = null }
    when (SpotifyImporter.sheet) {
        Kind.PLAYLIST -> SpotifyImportSheet(close)
        Kind.LIKED_SONGS -> LikedSongsImportSheet(close)
        null -> {}
    }
}

/** iOS SpotifyImportSheet: copies a public Spotify playlist into a new TIDAL playlist. */
@Composable
private fun SpotifyImportSheet(onDismiss: () -> Unit) {
    val colors = SdatTheme.colors
    var link by rememberSaveable { mutableStateOf("") }
    val start = { if (isSpotifyPlaylistLink(link)) SpotifyImporter.startPlaylist(link) }
    BottomSheet(onDismissRequest = onDismiss, title = "Import from Spotify") {
        SheetColumn {
            val state = SpotifyImporter.state
            when {
                state is State.Running -> Running(state, Kind.PLAYLIST)
                state is State.Done && state.outcome is Outcome.Playlist -> {
                    val report = state.outcome.report
                    GroupedList {
                        ListRow(report.name, detail = "${count(report.imported)} tracks", showTopSeparator = false)
                        ListRow("Open playlist", titleColor = colors.accent, showDisclosure = false, onClick = {
                            onDismiss()
                            SpotifyImporter.reset()
                            Chrome.push(Route.Playlist(report.playlistId))
                        })
                        ListRow("Import another", titleColor = colors.accent, showDisclosure = false, onClick = { link = ""; SpotifyImporter.reset() })
                    }
                    if (report.skipped > 0u) GroupedFooter("${count(report.skipped)} entries were skipped: local files, podcast episodes or tracks Spotify no longer has.")
                    Missing(report.missing)
                }
                else -> {
                    GroupedList {
                        TextField(
                            value = link,
                            onValueChange = { link = it },
                            placeholder = "Spotify playlist link",
                            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Go),
                            keyboardActions = KeyboardActions(onGo = { start() }),
                        )
                        ListRow("Import", titleColor = colors.accent, enabled = isSpotifyPlaylistLink(link), showDisclosure = false, onClick = start)
                        if (state is State.Failed && state.kind == Kind.PLAYLIST) ListRow(state.message, titleColor = colors.destructive)
                    }
                    GroupedFooter("The playlist must be public. In Spotify, use Share, then Copy link to playlist. SDAT creates a TIDAL playlist with the tracks TIDAL has.")
                }
            }
        }
    }
}

/** Adds the Liked Songs in the `YourLibrary.json` of a Spotify data export to the favourite tracks. */
@Composable
private fun LikedSongsImportSheet(onDismiss: () -> Unit) {
    val colors = SdatTheme.colors
    val context = LocalContext.current
    val uri = LocalUriHandler.current
    val scope = rememberCoroutineScope()
    var readError by rememberSaveable { mutableStateOf<String?>(null) }
    val pick = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { picked ->
        if (picked == null) return@rememberLauncherForActivityResult
        scope.launch {
            val bytes = withContext(Dispatchers.IO) { runCatching { context.contentResolver.openInputStream(picked)?.use { it.readBytes() } }.getOrNull() }
            readError = if (bytes == null) "SDAT can't read this file." else null
            bytes?.let(SpotifyImporter::startLikedSongs)
        }
    }
    BottomSheet(onDismissRequest = onDismiss, title = "Import Liked Songs") {
        SheetColumn {
            val state = SpotifyImporter.state
            when {
                state is State.Running -> Running(state, Kind.LIKED_SONGS)
                state is State.Done && state.outcome is Outcome.LikedSongs -> {
                    val report = state.outcome.report
                    GroupedList {
                        ListRow("Added to your tracks", detail = count(report.added), showTopSeparator = false)
                        ListRow("Already in My Collection", detail = count(report.already))
                        ListRow("Open Tracks", titleColor = colors.accent, showDisclosure = false, onClick = {
                            onDismiss()
                            SpotifyImporter.reset()
                            Chrome.push(Route.CollectionTracks)
                        })
                        ListRow("Import another file", titleColor = colors.accent, showDisclosure = false, onClick = SpotifyImporter::reset)
                    }
                    if (report.skipped > 0u) GroupedFooter("${count(report.skipped)} entries were skipped: local files or tracks Spotify no longer has.")
                    Missing(report.missing)
                }
                else -> {
                    SectionTitle("Get the file from Spotify")
                    GroupedList {
                        ListRow("1. Ask for your account data", subtitle = "spotify.com › Account › Privacy", showTopSeparator = false)
                        ListRow("2. Wait for Spotify's email", subtitle = "It can take a few days")
                        ListRow("3. Unzip what Spotify sends", subtitle = "Inside is YourLibrary.json")
                        ListRow("Open Spotify privacy settings", titleColor = colors.accent, showDisclosure = false, onClick = { uri.openUri("https://www.spotify.com/account/privacy/") })
                    }
                    Spacer(Modifier.height(16.dp))
                    GroupedList {
                        // Some file managers do not know the JSON type, so plain text and unknown files are offered too.
                        ListRow("Choose YourLibrary.json", titleColor = colors.accent, showTopSeparator = false, showDisclosure = false, onClick = {
                            pick.launch(arrayOf("application/json", "text/plain", "application/octet-stream"))
                        })
                        val message = readError ?: (state as? State.Failed)?.takeIf { it.kind == Kind.LIKED_SONGS }?.message
                        message?.let { ListRow(it, titleColor = colors.destructive) }
                    }
                    GroupedFooter("SDAT adds the songs TIDAL has to your favourite tracks. Songs already in My Collection stay as they are.")
                }
            }
        }
    }
}

@Composable
internal fun SheetColumn(content: @Composable ColumnScope.() -> Unit) {
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp).navigationBarsPadding(), content = content)
}

/** The running import, which may be of the other kind: one runs at a time. */
@Composable
private fun Running(state: State.Running, sheet: Kind) {
    val colors = SdatTheme.colors
    GroupedList {
        if (state.kind != sheet) ListRow(title(state.kind), showTopSeparator = false)
        ListRow(
            state.progress.label(state.kind),
            showTopSeparator = state.kind != sheet,
            trailing = { CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp) },
        )
        ListRow("Cancel", titleColor = colors.destructive, enabled = cancellable(state), showDisclosure = false, onClick = SpotifyImporter::cancel)
    }
}

@Composable
private fun Missing(missing: List<String>) {
    if (missing.isEmpty()) return
    SectionTitle("Not on TIDAL (${count(missing.size.toUInt())})")
    GroupedList {
        missing.forEachIndexed { i, track -> ListRow(track, showTopSeparator = i > 0) }
    }
}

/** Follows the import from anywhere in the app, above the bottom bar; a tap opens its sheet. */
@Composable
fun SpotifyImportPill(modifier: Modifier = Modifier) {
    val colors = SdatTheme.colors
    val state = SpotifyImporter.state
    if (state is State.Idle || SpotifyImporter.sheet != null) return
    val kind = when (state) {
        is State.Running -> state.kind
        is State.Failed -> state.kind
        is State.Done -> if (state.outcome is Outcome.Playlist) Kind.PLAYLIST else Kind.LIKED_SONGS
        State.Idle -> return
    }
    val (headline, subline) = when (state) {
        is State.Running -> title(state.kind) to state.progress.label(state.kind)
        is State.Failed -> "Import failed" to state.message
        is State.Done -> when (val outcome = state.outcome) {
            is Outcome.Playlist -> "\"${outcome.report.name}\" imported" to details(outcome.report.missing.size)
            is Outcome.LikedSongs -> "${count(outcome.report.added)} Liked Songs added" to details(outcome.report.missing.size)
        }
        State.Idle -> return
    }
    Raised(modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp), shape = capsule) {
        Row(
            Modifier.fillMaxWidth().height(60.dp).clip(capsule).clickable(role = Role.Button) { SpotifyImporter.sheet = kind }.padding(start = 14.dp, end = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            when (state) {
                is State.Running -> {
                    val p = state.progress
                    if (p == null || p.total == 0u) {
                        CircularProgressIndicator(Modifier.size(28.dp), color = colors.accent, trackColor = colors.separator, strokeWidth = 3.dp)
                    } else {
                        CircularProgressIndicator({ p.done.toFloat() / p.total.toFloat() }, Modifier.size(28.dp), color = colors.accent, trackColor = colors.separator, strokeWidth = 3.dp)
                    }
                }
                is State.Failed -> Badge("exclamationmark", colors.destructive, colors.onDestructive)
                else -> Badge("checkmark", colors.accent, colors.onAccent)
            }
            Column(Modifier.weight(1f)) {
                Text(headline, style = SdatType.subheadline, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(subline, style = SdatType.footnote, color = colors.secondaryContent, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            Box(
                Modifier.size(44.dp).clip(CircleShape).then(if (state is State.Running) Modifier else Modifier.clickable(role = Role.Button, onClick = SpotifyImporter::reset)),
                contentAlignment = Alignment.Center,
            ) {
                if (state is State.Running) SdatIcon("chevron.up", null, size = 22.dp, tint = colors.secondaryContent)
                else SdatIcon("xmark", "Dismiss", size = 20.dp, tint = colors.secondaryContent)
            }
        }
    }
}

@Composable
private fun Badge(symbol: String, background: Color, tint: Color) {
    Box(Modifier.size(28.dp).background(background, CircleShape), contentAlignment = Alignment.Center) {
        SdatIcon(symbol, null, size = 18.dp, tint = tint)
    }
}

private fun title(kind: Kind) = when (kind) {
    Kind.PLAYLIST -> "Importing Spotify playlist"
    Kind.LIKED_SONGS -> "Importing Liked Songs"
}

private fun details(missing: Int) = if (missing == 0) "Tap for details" else "${count(missing.toUInt())} not on TIDAL · Tap for details"

/** A playlist import always finishes saving, so that a cancel never leaves half a playlist. */
private fun cancellable(state: State.Running) = state.kind == Kind.LIKED_SONGS || state.progress?.stage != ImportStage.SAVING

private fun count(n: UInt): String = NumberFormat.getIntegerInstance().format(n.toLong())

private fun ImportProgress?.label(kind: Kind): String {
    val stage = when (this?.stage) {
        null, ImportStage.READING -> "Reading from Spotify"
        ImportStage.MATCHING -> "Finding tracks on TIDAL"
        ImportStage.SAVING -> if (kind == Kind.PLAYLIST) return "Creating the playlist…" else "Adding to My Collection"
    }
    return if (this == null || total == 0u) "$stage…" else "$stage · ${count(done)} of ${count(total)}"
}
