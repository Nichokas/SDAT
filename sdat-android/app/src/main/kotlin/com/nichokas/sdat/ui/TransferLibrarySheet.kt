package com.nichokas.sdat.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import com.nichokas.sdat.core.AccountTransfer
import com.nichokas.sdat.core.AccountTransfer.State
import com.nichokas.sdat.ui.kit.BottomSheet
import com.nichokas.sdat.ui.kit.GroupedFooter
import com.nichokas.sdat.ui.kit.GroupedList
import com.nichokas.sdat.ui.kit.ListRow
import com.nichokas.sdat.ui.kit.SdatTheme
import com.nichokas.sdat.ui.kit.SdatType
import com.nichokas.sdat.ui.kit.SectionTitle
import uniffi.tonearm_ffi.TransferDirection
import uniffi.tonearm_ffi.TransferStage

/** iOS TransferLibrarySheet: copies favourites and playlists between this TIDAL account and another, in either direction. */
@Composable
fun TransferLibrarySheet(onDismiss: () -> Unit) {
    val colors = SdatTheme.colors
    BottomSheet(onDismissRequest = onDismiss, title = "Transfer library") {
        Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp).navigationBarsPadding()) {
            when (val state = AccountTransfer.state) {
                State.Idle, is State.Failed -> {
                    GroupedList {
                        ListRow(
                            "Import from another account",
                            subtitle = "Into the account signed in here",
                            showTopSeparator = false,
                            onClick = { AccountTransfer.start(TransferDirection.IMPORT) },
                        )
                        ListRow(
                            "Export to another account",
                            subtitle = "From the account signed in here",
                            onClick = { AccountTransfer.start(TransferDirection.EXPORT) },
                        )
                        if (state is State.Failed) Note(state.message, colors.destructive, separator = true)
                    }
                    GroupedFooter(
                        "Copies favourite tracks, albums, artists and playlists, and your own playlists. Nothing is deleted, " +
                            "and items already in the destination are skipped.",
                    )
                }
                is State.SigningIn -> {
                    val uri = LocalUriHandler.current
                    var openError by remember(state.url) { mutableStateOf<String?>(null) }
                    Column(
                        Modifier.fillMaxWidth().padding(vertical = 24.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(20.dp),
                    ) {
                        Text(
                            if (state.direction == TransferDirection.IMPORT) "Sign in to the account to import from" else "Sign in to the account to export to",
                            style = SdatType.title3,
                            fontWeight = FontWeight.SemiBold,
                            textAlign = TextAlign.Center,
                        )
                        val code = state.code
                        if (code == null) CircularProgressIndicator(Modifier.size(24.dp), color = colors.secondaryContent, strokeWidth = 2.dp)
                        else DeviceCode("Enter this code on TIDAL", code)
                        openError?.let { Text(it, style = SdatType.footnote, color = colors.destructive, textAlign = TextAlign.Center) }
                    }
                    state.url?.let { url -> OpenTidalButton(onClick = { openError = uri.openDeviceLogin(url) }) }
                    GroupedFooter(
                        "Sign in with the OTHER TIDAL account, not the one signed in here. Your browser and the TIDAL app " +
                            "are probably signed in to this one: open link.tidal.com in a private tab, or sign out there first.",
                        Modifier.padding(top = 8.dp),
                    )
                    GroupedList(Modifier.padding(top = 16.dp)) {
                        ListRow("Cancel", titleColor = colors.destructive, showTopSeparator = false, showDisclosure = false, onClick = AccountTransfer::cancel)
                    }
                }
                is State.Running -> {
                    GroupedList {
                        Column(Modifier.fillMaxWidth().padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                            Text(state.label(), style = SdatType.body)
                            val progress = state.progress
                            if (progress != null && progress.stage == TransferStage.SAVING && progress.total > 0u) {
                                LinearProgressIndicator(
                                    progress = { progress.done.toFloat() / progress.total.toFloat() },
                                    modifier = Modifier.fillMaxWidth(),
                                    color = colors.accent,
                                    trackColor = colors.separator,
                                )
                            } else {
                                LinearProgressIndicator(Modifier.fillMaxWidth(), color = colors.accent, trackColor = colors.separator)
                            }
                        }
                        // The core stops at its next step; the sheet need not wait for it.
                        ListRow(
                            if (state.cancelling) "Cancelling…" else "Cancel",
                            titleColor = colors.destructive,
                            enabled = !state.cancelling,
                            showDisclosure = false,
                            onClick = { AccountTransfer.cancel(); onDismiss() },
                        )
                    }
                    GroupedFooter(
                        "You can close this sheet while the transfer runs. If you cancel, what was copied stays, and a later " +
                            "transfer copies only what is still missing.",
                    )
                }
                is State.Done -> {
                    val report = state.report
                    SectionTitle(if (state.direction == TransferDirection.IMPORT) "Added to this account" else "Added to the other account")
                    GroupedList {
                        ListRow("Tracks", detail = "${report.tracks}", showTopSeparator = false)
                        ListRow("Albums", detail = "${report.albums}")
                        ListRow("Artists", detail = "${report.artists}")
                        ListRow("Playlists", detail = "${report.playlists}")
                        ListRow("Tracks in playlists", detail = "${report.playlistTracks}")
                        ListRow("Already there", detail = "${report.already}")
                        ListRow("Done", titleColor = colors.accent, showDisclosure = false, onClick = { AccountTransfer.reset(); onDismiss() })
                    }
                    if (report.failed.isNotEmpty()) {
                        SectionTitle("Not transferred (${report.failed.size})")
                        GroupedList {
                            report.failed.forEachIndexed { i, item -> Note(item, colors.content, separator = i > 0) }
                        }
                        GroupedFooter("TIDAL refused these, for example because they are not available in the destination account's country.")
                    }
                }
            }
        }
    }
}

/** A row whose text wraps, for messages and item names a single line would cut off. */
@Composable
private fun Note(text: String, color: Color, separator: Boolean) {
    if (separator) HorizontalDivider(Modifier.padding(start = 16.dp), thickness = 0.5.dp, color = SdatTheme.colors.separator)
    Text(text, Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 14.dp), style = SdatType.body, color = color)
}

private fun State.Running.label(): String {
    val progress = progress
    if (progress == null || progress.stage == TransferStage.READING) {
        return if (progress == null || progress.done == 0u) "Reading both libraries…" else "Reading both libraries… ${progress.done} items"
    }
    val target = if (direction == TransferDirection.IMPORT) "this account" else "the other account"
    return if (progress.total == 0u) "Copying to $target…" else "Copying to $target… ${progress.done} of ${progress.total}"
}
