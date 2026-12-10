package com.nichokas.sdat.ui

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.compose.LifecycleResumeEffect
import com.nichokas.sdat.core.Chrome
import com.nichokas.sdat.core.Live
import com.nichokas.sdat.core.LiveMode
import com.nichokas.sdat.ui.kit.BottomSheet
import com.nichokas.sdat.ui.kit.GroupedFooter
import com.nichokas.sdat.ui.kit.GroupedList
import com.nichokas.sdat.ui.kit.ListRow
import com.nichokas.sdat.ui.kit.SdatTheme
import com.nichokas.sdat.ui.kit.SdatType
import com.nichokas.sdat.ui.kit.SectionTitle
import com.nichokas.sdat.ui.kit.Stepper
import com.nichokas.sdat.ui.kit.Switch
import kotlinx.coroutines.delay
import uniffi.tonearm_ffi.LiveDiagnostics
import uniffi.tonearm_ffi.LiveGuestLink
import uniffi.tonearm_ffi.LiveLinkState
import uniffi.tonearm_ffi.LivePath

/** iOS LiveSheet: start, share the QR code, listeners, guest control, output delay, leave. */
@Composable
fun LiveSheet() {
    RequestLocalNetwork(Live.mode.active)
    BottomSheet(onDismissRequest = { Live.dismissEnded(); Live.showSheet = false }, title = "Listen Together") {
        Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp).navigationBarsPadding()) {
            LiveContent()
        }
    }
}

@Composable
private fun LiveContent() {
    val colors = SdatTheme.colors
    when (val mode = Live.mode) {
        LiveMode.Idle -> {
            GroupedList {
                ListRow("Start a session", titleColor = colors.accent, showTopSeparator = false, showDisclosure = false, onClick = Live::startHosting)
                ListRow("Scan an invitation", titleColor = colors.accent, showDisclosure = false, onClick = { Live.showScanner = true })
            }
            GroupedFooter("Everyone listens with their own TIDAL account. The host controls playback and can let guests help.")
        }
        LiveMode.Starting, LiveMode.Joining -> GroupedList {
            ListRow(
                if (mode == LiveMode.Starting) "Starting…" else "Joining…",
                showTopSeparator = false,
                trailing = { CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp) },
            )
            ListRow("Cancel", titleColor = colors.destructive, showDisclosure = false, onClick = Live::leave)
        }
        LiveMode.Hosting -> {
            if (Live.peerOffline) OfflineNotice("A guest can't be reached")
            Live.invite?.let { invite ->
                GroupedList {
                    Box(Modifier.fillMaxWidth().padding(vertical = 8.dp), contentAlignment = Alignment.Center) { QrCode(invite) }
                    ShareRow(invite)
                }
                GroupedFooter("Friends scan this from My Collection.")
            }
            GroupedList {
                ListRow("Allow guests to control playback", showTopSeparator = false, trailing = { Switch(Live.guestControl, Live::allowGuestControl) })
            }
            GroupedFooter("Play, pause, skip, and add, reorder and remove songs in the queue.")
            SectionTitle("Listening (${Live.guests.size})")
            GroupedList {
                if (Live.guests.isEmpty()) ListRow("Nobody yet", titleColor = colors.secondaryContent, showTopSeparator = false)
                Live.guests.forEachIndexed { i, g -> ListRow(g.name, showTopSeparator = i > 0) }
            }
            ConnectionSection()
            Destructive("End session")
        }
        LiveMode.Joined -> {
            if (Live.peerOffline) OfflineNotice(if (Live.reconnecting) "Reconnecting…" else "Waiting for the network…")
            GroupedList {
                ListRow("Host", detail = Live.hostName, showTopSeparator = false)
                Text(
                    when {
                        Live.canEditSharedQueue -> "The host lets you play, pause, skip, and add, reorder and remove songs."
                        Live.guestControl -> "The host lets you play, pause, skip and add songs."
                        else -> "The host controls playback."
                    },
                    style = SdatType.footnote,
                    color = colors.secondaryContent,
                    modifier = Modifier.padding(horizontal = 16.dp, vertical = 10.dp),
                )
            }
            GroupedList(Modifier.padding(top = 24.dp)) {
                // The stepper counts steps of 10 ms, as iOS's Stepper(step: 10).
                ListRow(
                    "Output delay: ${Live.extraLatencyMs} ms",
                    showTopSeparator = false,
                    trailing = { Stepper(Live.extraLatencyMs / 10, { Live.extraLatencyMs = it * 10 }, Modifier, 0..50) },
                )
            }
            GroupedFooter("Raise this if your speakers or headphones sound behind.")
            ConnectionSection()
            Destructive("Leave")
        }
        is LiveMode.Ended -> GroupedList {
            ListRow(mode.message, showTopSeparator = false)
            ListRow("OK", titleColor = colors.accent, showDisclosure = false, onClick = Live::dismissEnded)
        }
    }
}

/** What the Listen Together link is doing, refreshed every second while the sheet is open. */
@Composable
private fun ConnectionSection() {
    var tick by remember { mutableIntStateOf(0) }
    LaunchedEffect(Unit) {
        while (true) {
            delay(1_000)
            tick++
        }
    }
    val rows = remember(tick) { Live.connection()?.let(::guestConnectionRows) ?: hostConnectionRows(Live.guestLinks()) }
    val colors = SdatTheme.colors
    val digits = SdatType.footnote.copy(fontFeatureSettings = "tnum")
    SectionTitle("Connection")
    GroupedList {
        Column(Modifier.padding(horizontal = 16.dp, vertical = 10.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            if (rows.isEmpty()) Text("Nobody yet", style = SdatType.footnote, color = colors.secondaryContent)
            rows.forEach { (label, value) ->
                Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                    Text(label, Modifier.weight(0.35f), style = SdatType.footnote, color = colors.secondaryContent, maxLines = 1)
                    Text(value, Modifier.weight(0.65f), style = digits, color = colors.content)
                }
            }
        }
    }
}

internal fun guestConnectionRows(d: LiveDiagnostics): List<Pair<String, String>> = listOf(
    "State" to when (val l = d.link) {
        LiveLinkState.Joining -> "Joining"
        LiveLinkState.Connected -> "Connected"
        LiveLinkState.Rejoining -> "Rejoining"
        is LiveLinkState.Reconnecting -> "Reconnecting for ${secs(l.downMs)}"
        LiveLinkState.Ended -> "Ended"
    },
    "Path" to when (d.path) {
        LivePath.DIRECT -> "Direct"
        LivePath.RELAY -> "Relay"
        LivePath.UNKNOWN -> "–"
    } + (d.pathRttMs?.let { ", RTT $it ms" } ?: ""),
    "Last heard" to "${secs(d.heardAgoMs)} ago",
    "Clock" to if (d.clockRttMs != null && d.clockOffsetMs != null) "RTT ${d.clockRttMs} ms, offset ${d.clockOffsetMs} ms" else "Calibrating",
    "Sync" to (d.driftMs?.let(::signedMs) ?: "–"),
    "Reconnects" to "${d.reconnects}",
)

internal fun hostConnectionRows(links: List<LiveGuestLink>): List<Pair<String, String>> =
    links.map { it.name to "${if (it.reachable) "Reachable" else "Unreachable"}, heard ${secs(it.heardAgoMs)} ago" }

/** "0.4 s" under 10 s, then whole seconds, then minutes. */
internal fun secs(ms: Long): String {
    val v = ms.coerceAtLeast(0)
    return when {
        v < 10_000 -> "${v / 1000}.${v % 1000 / 100} s"
        v < 60_000 -> "${v / 1000} s"
        else -> "${v / 60_000} min ${v / 1000 % 60} s"
    }
}

internal fun signedMs(ms: Long) = when {
    ms > 0 -> "+$ms ms ahead"
    ms < 0 -> "$ms ms behind"
    else -> "0 ms"
}

@Composable
private fun OfflineNotice(title: String) {
    GroupedList(Modifier.padding(bottom = 24.dp)) {
        ListRow(
            title,
            showTopSeparator = false,
            titleColor = SdatTheme.colors.destructive,
            trailing = { CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp) },
        )
        Text(
            "Playback controls are paused until both devices reconnect.",
            style = SdatType.footnote,
            color = SdatTheme.colors.secondaryContent,
            modifier = Modifier.padding(start = 16.dp, end = 16.dp, bottom = 12.dp),
        )
    }
}

@Composable
private fun Destructive(title: String) {
    GroupedList(Modifier.padding(top = 24.dp)) {
        ListRow(title, titleColor = SdatTheme.colors.destructive, showTopSeparator = false, showDisclosure = false, onClick = Live::leave)
    }
}

@Composable
private fun ShareRow(invite: String) {
    val context = LocalContext.current
    ListRow("Share link", titleColor = SdatTheme.colors.accent, showDisclosure = false, onClick = {
        val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, invite)
        context.startActivity(Intent.createChooser(send, null))
    })
}

/** A playlist invitation opens the join sheet in place of the scanner and the Listen Together sheet. */
private fun openScanned(text: String) {
    val link = playlistInviteLink(text) ?: return Live.open(text)
    Live.showScanner = false
    Live.showSheet = false
    Chrome.joinPlaylistLink = link
}

/**
 * Apps targeting Android 17 reach the local network only with this permission; without it iroh falls back to a relay
 * (slower, still in sync). Asked when a session starts or is joined, as iOS's local network prompt.
 */
@Composable
private fun RequestLocalNetwork(active: Boolean) {
    if (Build.VERSION.SDK_INT < 37) return
    val context = LocalContext.current
    val request = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {}
    LaunchedEffect(active) {
        if (active && context.checkSelfPermission(Manifest.permission.ACCESS_LOCAL_NETWORK) != PackageManager.PERMISSION_GRANTED) {
            request.launch(Manifest.permission.ACCESS_LOCAL_NETWORK)
        }
    }
}

/** iOS LiveScannerSheet: the camera reads an invitation, or explains how to allow the camera. */
@Composable
fun ScannerSheet(onDismiss: () -> Unit) {
    val context = LocalContext.current
    var granted by remember { mutableStateOf(context.checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) }
    var denied by remember { mutableStateOf(false) }
    val request = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted = it; denied = !it }
    LaunchedEffect(Unit) { if (!granted) request.launch(Manifest.permission.CAMERA) }
    // Access granted in Settings while the sheet stays open.
    LifecycleResumeEffect(Unit) {
        if (context.checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
            granted = true
            denied = false
        }
        onPauseOrDispose {}
    }
    BottomSheet(onDismissRequest = onDismiss, title = "Scan invitation") {
        when {
            granted -> AndroidView(
                factory = { QrScannerView(it, ::openScanned) },
                modifier = Modifier.fillMaxSize(),
                onRelease = QrScannerView::release,
            )
            denied -> Column(
                Modifier.fillMaxSize().padding(32.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp, Alignment.CenterVertically),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                SdatIcon("camera", null, size = 44.dp, tint = SdatTheme.colors.secondaryContent)
                Text("Camera access needed", style = SdatType.title3, color = SdatTheme.colors.content)
                Text("Allow camera access for SDAT in Settings to scan invitations.", style = SdatType.body, color = SdatTheme.colors.secondaryContent)
                Text(
                    "Open Settings",
                    style = SdatType.body,
                    color = SdatTheme.colors.accent,
                    modifier = Modifier.padding(top = 8.dp).clickable {
                        context.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", context.packageName, null)))
                    },
                )
            }
        }
    }
}
