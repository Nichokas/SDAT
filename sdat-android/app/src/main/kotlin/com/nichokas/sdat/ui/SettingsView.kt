package com.nichokas.sdat.ui

import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts.PickVisualMedia
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.core.net.toUri
import com.nichokas.sdat.R
import com.nichokas.sdat.core.Accent
import com.nichokas.sdat.core.AudioCache
import com.nichokas.sdat.core.BitPerfectState
import com.nichokas.sdat.core.Chrome
import com.nichokas.sdat.core.CrashReporting
import com.nichokas.sdat.core.Downloads
import com.nichokas.sdat.core.Fmt
import com.nichokas.sdat.core.GoogleDrive
import com.nichokas.sdat.core.Preferences
import com.nichokas.sdat.core.Region
import com.nichokas.sdat.core.Route
import com.nichokas.sdat.core.Secrets
import com.nichokas.sdat.core.Session
import com.nichokas.sdat.core.SpotifyImporter
import com.nichokas.sdat.core.detail
import com.nichokas.sdat.core.eraseAll
import com.nichokas.sdat.core.label
import com.nichokas.sdat.core.qualities
import com.nichokas.sdat.core.statsUser
import com.nichokas.sdat.core.syncStats
import com.nichokas.sdat.ui.kit.AlertButton
import com.nichokas.sdat.ui.kit.AlertButtonLayout
import com.nichokas.sdat.ui.kit.AlertButtonRole
import com.nichokas.sdat.ui.kit.AlertDialog
import com.nichokas.sdat.ui.kit.GroupedFooter
import com.nichokas.sdat.ui.kit.GroupedList
import com.nichokas.sdat.ui.kit.ListRow
import com.nichokas.sdat.ui.kit.Menu
import com.nichokas.sdat.ui.kit.MenuAction
import com.nichokas.sdat.ui.kit.SdatTheme
import com.nichokas.sdat.ui.kit.SdatType
import com.nichokas.sdat.ui.kit.SectionTitle
import com.nichokas.sdat.ui.kit.Switch
import com.nichokas.sdat.ui.kit.TextField
import com.nichokas.sdat.ui.kit.colorScheme
import uniffi.tonearm_ffi.Quality
import uniffi.tonearm_ffi.VolumeNormalization
import uniffi.tonearm_ffi.audioCacheLimitPresets
import uniffi.tonearm_ffi.statsDriveAvailable

/** iOS SettingsView: same sections, rows and confirmations. */
@Composable
fun SettingsView(session: Session, prefs: Preferences, secrets: Secrets, crashReporting: CrashReporting, setQuality: (Quality) -> Unit, setDolbyAtmos: (Boolean) -> Unit, setPreload: (Boolean) -> Unit, setAutoplay: (Boolean) -> Unit, setNormalization: (VolumeNormalization) -> Unit, bitPerfect: BitPerfectState, setBitPerfect: (Boolean) -> Unit, onBack: () -> Unit) {
    val context = LocalContext.current
    var confirmLogout by remember { mutableStateOf(false) }
    var confirmErase by remember { mutableStateOf(false) }
    var confirmClearCache by remember { mutableStateOf(false) }
    var showTransfer by remember { mutableStateOf(false) }
    val lastFm = rememberLastFmConnect(prefs, secrets)
    var listenBrainzToken by remember { mutableStateOf("") }
    var hasListenBrainz by remember { mutableStateOf(secrets.get(Secrets.LISTENBRAINZ_TOKEN) != null) }
    val destructive = SdatTheme.colors.destructive
    LaunchedEffect(Unit) { Region.loadAutomatic() }
    LaunchedEffect(Unit) { AudioCache.refresh() }
    val pickPicture = rememberLauncherForActivityResult(PickVisualMedia()) { uri -> uri?.let(session::changeProfilePicture) }

    SdatPage(title = "Settings", onBack = onBack) {
        item {
            Section("Account") {
                ListRow(
                    "Change profile picture",
                    showTopSeparator = false,
                    enabled = !session.uploadingPicture,
                    leading = { Box(Modifier.size(40.dp)) { Avatar(session.profilePicture) } },
                    trailing = { if (session.uploadingPicture) CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp) },
                    showDisclosure = false,
                    onClick = { pickPicture.launch(PickVisualMediaRequest(PickVisualMedia.ImageOnly)) },
                )
                ListRow("Sessions and devices", onClick = { context.open("https://account.tidal.com/") }, showDisclosure = false)
                ListRow("Log out", titleColor = destructive, onClick = { confirmLogout = true }, showDisclosure = false)
            }
        }
        item {
            Section("Appearance") {
                ListRow("Accent", subtitle = prefs.accent.label, showTopSeparator = false, trailing = { AccentPicker(prefs.accent) { prefs.accent = it } })
            }
        }
        item {
            Section("Playback") {
                val bitPerfectOn = prefs.bitPerfect
                QualityRow("Streaming quality", prefs.streamingQuality, setQuality)
                ToggleRow(
                    "Dolby Atmos",
                    prefs.dolbyAtmos && prefs.atmosSupported && !bitPerfectOn,
                    setDolbyAtmos,
                    subtitle = when {
                        !prefs.atmosSupported -> "This device can't play Dolby Atmos"
                        bitPerfectOn -> OFF_FOR_BIT_PERFECT
                        else -> "Play the Atmos mix of tracks that have one"
                    },
                    enabled = prefs.atmosSupported && !bitPerfectOn,
                )
                ToggleRow("Preload next tracks", prefs.preloadNext, setPreload)
                ToggleRow("Autoplay similar music", prefs.autoplay, setAutoplay)
                ListRow(
                    "Normalize volume",
                    subtitle = if (bitPerfectOn) OFF_FOR_BIT_PERFECT else null,
                    enabled = !bitPerfectOn,
                    trailing = {
                        val shown = if (bitPerfectOn) VolumeNormalization.OFF else prefs.volumeNormalization
                        ChoiceMenu(shown, VolumeNormalization.entries, { it.label }, "Normalize volume", setNormalization, enabled = !bitPerfectOn)
                    },
                )
                ToggleRow("Bit-perfect", bitPerfectOn, setBitPerfect, subtitle = bitPerfect.subtitle, enabled = bitPerfect != BitPerfectState.Unavailable)
            }
            GroupedFooter(
                "Evens out loudness between tracks with TIDAL's loudness data. Automatic keeps an album's own balance while you play the album. Tracks are only turned down, never up.\n\n" +
                    "Bit-perfect sends lossless tracks to a USB DAC exactly as decoded, at their own bit depth and sample rate. Android leaves the volume to the DAC then.",
            )
        }
        item {
            Section("Downloads") {
                ListRow("Download quality", detail = "Highest available", showTopSeparator = false)
                ToggleRow("Download over cellular", prefs.downloadOverCellular, { prefs.downloadOverCellular = it })
                ListRow("Manage downloads", detail = Fmt.bytes(Downloads.totalSize), onClick = { Chrome.push(Route.Downloads) })
            }
        }
        item {
            val usage = AudioCache.usage
            Section("Cache") {
                ListRow(
                    "Used",
                    detail = if (AudioCache.on) "${Fmt.cacheBytes(usage.bytes.toLong())} of ${Fmt.cacheBytes(AudioCache.limit)} · ${usage.tracks} tracks" else "Off",
                    showTopSeparator = false,
                )
                ListRow("Size limit", trailing = {
                    val presets = remember { audioCacheLimitPresets().map { it.toLong() } }
                    ChoiceMenu(AudioCache.limit, presets, { if (it == 0L) "Off" else Fmt.cacheBytes(it) }, "Size limit", AudioCache::setLimit)
                })
                ListRow("Clear Cache", titleColor = destructive, enabled = usage.tracks > 0u, showDisclosure = false, onClick = { confirmClearCache = true })
            }
            GroupedFooter("Played and upcoming tracks stay on disk, so they start sooner and play without a connection. When the cache is full, the tracks played longest ago go first.")
        }
        item {
            Section("Scrobbling") {
                ToggleRow("Last.fm", prefs.scrobbleLastFm, { prefs.scrobbleLastFm = it }, first = true)
                val user = statsUser(secrets.lastFmUser)
                if (prefs.scrobbleLastFm) {
                    if (user != null) {
                        ListRow("Connected as", detail = user)
                        ListRow("Disconnect Last.fm", titleColor = destructive, showDisclosure = false, onClick = secrets::disconnectLastFm)
                    } else {
                        ListRow(
                            if (lastFm.pending) "Connecting…" else "Connect Last.fm",
                            titleColor = SdatTheme.colors.accent,
                            enabled = !lastFm.pending,
                            showDisclosure = false,
                            onClick = lastFm::start,
                        )
                        lastFm.error?.let { ListRow(it, titleColor = destructive) }
                    }
                }
                // Outside the scrobbling rows, so a stored "on" can still be turned off while scrobbling is off.
                if (user != null) {
                    ToggleRow("Stats from Last.fm", prefs.statsFromLastFm, { prefs.statsFromLastFm = it }, subtitle = "Off: stats count the plays recorded by SDAT")
                }
                if (secrets.driveConnection != null) {
                    ListRow("Disconnect Google Drive", titleColor = destructive, showDisclosure = false, onClick = secrets::disconnectDrive)
                } else if (remember { statsDriveAvailable() }) {
                    ListRow(
                        if (GoogleDrive.pending) "Connecting…" else "Connect Google Drive",
                        subtitle = "Stats count the plays on all your connected devices",
                        titleColor = SdatTheme.colors.accent,
                        enabled = !GoogleDrive.pending,
                        showDisclosure = false,
                        onClick = { GoogleDrive.start(save = { secrets.set(Secrets.DRIVE_CONNECTION, it) }, sync = { syncStats(secrets) }) },
                    )
                    GoogleDrive.error?.let { ListRow(it, titleColor = destructive) }
                }
                ToggleRow("ListenBrainz", prefs.scrobbleListenBrainz, { prefs.scrobbleListenBrainz = it })
                if (prefs.scrobbleListenBrainz) {
                    if (hasListenBrainz) {
                        ListRow("Remove ListenBrainz token", titleColor = destructive, showDisclosure = false, onClick = {
                            secrets.set(Secrets.LISTENBRAINZ_TOKEN, null)
                            hasListenBrainz = false
                        })
                    } else {
                        TextField(
                            value = listenBrainzToken,
                            onValueChange = { listenBrainzToken = it },
                            placeholder = "ListenBrainz user token",
                            visualTransformation = PasswordVisualTransformation(),
                            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                            keyboardActions = KeyboardActions(onDone = {
                                val t = listenBrainzToken.trim()
                                if (t.isNotEmpty()) {
                                    try {
                                        secrets.set(Secrets.LISTENBRAINZ_TOKEN, t)
                                        listenBrainzToken = ""
                                        hasListenBrainz = true
                                    } catch (_: Exception) {
                                        Toast.makeText(context, "Couldn't save the ListenBrainz token", Toast.LENGTH_LONG).show()
                                    }
                                }
                            }),
                        )
                    }
                }
            }
        }
        item {
            Section("Library") {
                ListRow("Import Spotify playlist", showTopSeparator = false, onClick = { SpotifyImporter.sheet = SpotifyImporter.Kind.PLAYLIST })
                ListRow("Import Spotify Liked Songs", onClick = { SpotifyImporter.sheet = SpotifyImporter.Kind.LIKED_SONGS })
                ListRow("Transfer library", onClick = { showTransfer = true })
            }
            GroupedFooter("Liked Songs come from the file Spotify sends with your account data.")
        }
        item {
            Section("TIDAL") {
                ListRow("Country / Region", detail = Region.label, showTopSeparator = false, onClick = { Chrome.push(Route.Country) })
            }
            GroupedFooter("Catalogue region for TIDAL requests. Applies to pages you open next.")
        }
        item {
            Section("Developer") {
                ListRow("Diagnostics", showTopSeparator = false, onClick = { Chrome.push(Route.Diagnostics) })
                ListRow("Erase all app data", titleColor = destructive, showDisclosure = false, onClick = { confirmErase = true })
            }
            GroupedFooter("Signs out and deletes the TIDAL session, Last.fm and ListenBrainz tokens, the Google Drive connection, settings, caches and stored files. Plays already in Google Drive stay there.")
        }
        item {
            Section("About") {
                ListRow("Version", detail = context.versionName(), showTopSeparator = false)
                ListRow("Source code", titleColor = SdatTheme.colors.accent, showDisclosure = false, onClick = { context.open("https://github.com/nichokas/Tonearm") })
            }
        }
        // Room for the floating tab bar, which stays over Settings as on iOS.
        item { Spacer(Modifier.navigationBarsPadding().height(86.dp)) }
    }

    GoogleDrive.login?.let { login ->
        DriveCodeDialog(
            login.userCode(),
            onOpen = {
                context.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("Google code", login.userCode()))
                context.open(login.verificationUrl())
            },
            onCancel = GoogleDrive::cancel,
        )
    }
    if (showTransfer) TransferLibrarySheet(onDismiss = { showTransfer = false })
    if (confirmErase) {
        Confirm("Erase all app data?", "This cannot be undone.", "Erase everything", onDismiss = { confirmErase = false }) {
            eraseAll(context, session, prefs, secrets, crashReporting)
        }
    }
    if (confirmClearCache) {
        Confirm("Clear the cache?", "Cached tracks are deleted. They download again when you play them.", "Clear Cache", onDismiss = { confirmClearCache = false }, onConfirm = { AudioCache.purge(keepPlaying = true) })
    }
    if (confirmLogout) {
        Confirm("Log out of TIDAL?", null, "Log out", onDismiss = { confirmLogout = false }, onConfirm = session::signOut)
    }
}

@Composable
internal fun Section(title: String, content: @Composable () -> Unit) {
    SectionTitle(title)
    GroupedList { content() }
}

@Composable
internal fun ToggleRow(title: String, checked: Boolean, onChange: (Boolean) -> Unit, first: Boolean = false, subtitle: String? = null, enabled: Boolean = true) {
    ListRow(title, subtitle = subtitle, showTopSeparator = !first, enabled = enabled, trailing = { Switch(checked, onChange, enabled = enabled) })
}

private const val OFF_FOR_BIT_PERFECT = "Off while bit-perfect is on"

private val BitPerfectState.subtitle: String
    get() = when (this) {
        BitPerfectState.Off -> "Lossless audio, untouched, to a USB DAC"
        BitPerfectState.Unavailable -> "Needs Android 14 or later"
        BitPerfectState.NoDac -> "Connect a USB DAC that supports it"
        is BitPerfectState.Ready -> "Ready on $dac"
        is BitPerfectState.Active -> "${format.label} on $dac"
    }

/** One swatch per [Accent], each in its own scheme's accent for the current light or dark mode. */
@Composable
private fun AccentPicker(selection: Accent, onSelect: (Accent) -> Unit) {
    val context = LocalContext.current
    val colors = SdatTheme.colors
    Row(Modifier.selectableGroup(), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        for (accent in Accent.entries) {
            val swatch = remember(accent, colors.isDark, context) { colorScheme(accent, colors.isDark, context).primary }
            val selected = accent == selection
            Box(
                Modifier.size(40.dp).clip(CircleShape)
                    .selectable(selected, role = Role.RadioButton) { onSelect(accent) }
                    .semantics { contentDescription = accent.label },
                contentAlignment = Alignment.Center,
            ) {
                Box(
                    Modifier.size(28.dp)
                        .then(if (selected) Modifier.border(2.dp, colors.content, CircleShape).padding(4.dp) else Modifier)
                        .background(swatch, CircleShape),
                )
            }
        }
    }
}

@Composable
private fun QualityRow(title: String, selection: Quality, onSelect: (Quality) -> Unit) {
    ListRow(title, showTopSeparator = false, trailing = {
        QualityMenu(selection, onSelect) { toggle ->
            Row(
                Modifier.clickable(role = Role.Button, onClickLabel = "Maximum quality", onClick = toggle),
                horizontalArrangement = Arrangement.spacedBy(4.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                QualityLogo(selection, 15.dp)
                SdatIcon("chevron.up.chevron.down", contentDescription = null, size = 12.dp, tint = SdatTheme.colors.secondaryContent)
            }
        }
    })
}

/** iOS QualityMenu: the streaming-quality picker behind [label], which opens it with the toggle it is given. */
@Composable
fun QualityMenu(selection: Quality, onSelect: (Quality) -> Unit, label: @Composable (toggle: () -> Unit) -> Unit) {
    var open by remember { mutableStateOf(false) }
    Menu(
        expanded = open,
        onExpandedChange = { open = it },
        actions = qualities.map { q ->
            MenuAction(q.label, systemName = if (q == selection) "checkmark" else null, onClick = { onSelect(q) }, subtitle = q.detail)
        },
        anchor = label,
    )
}

@Composable
private fun <T> ChoiceMenu(selection: T, options: List<T>, label: (T) -> String, clickLabel: String, onSelect: (T) -> Unit, enabled: Boolean = true) {
    var open by remember { mutableStateOf(false) }
    Menu(expanded = open, onExpandedChange = { open = it }, actions = options.map { option ->
        MenuAction(label(option), systemName = if (option == selection) "checkmark" else null, onClick = { onSelect(option) })
    }, anchor = { toggle ->
        Row(
            Modifier.clickable(enabled = enabled, role = Role.Button, onClickLabel = clickLabel, onClick = toggle),
            horizontalArrangement = Arrangement.spacedBy(4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(label(selection), style = SdatType.body, color = SdatTheme.colors.secondaryContent)
            SdatIcon("chevron.up.chevron.down", contentDescription = null, size = 12.dp, tint = SdatTheme.colors.secondaryContent)
        }
    })
}

/** The iOS quality badge images; scale matches iOS QualityLogo. */
@Composable
fun QualityLogo(quality: Quality, height: Dp) {
    val (res, scale) = when (quality) {
        Quality.HI_FI -> R.drawable.quality_hires to 1.25f
        Quality.CD -> R.drawable.quality_cd to 0.95f
        Quality.AAC -> R.drawable.quality_aac to 1.3f
    }
    Image(painterResource(res), contentDescription = quality.label, modifier = Modifier.height(height * scale))
}

@Composable
private fun Confirm(title: String, message: String?, action: String, onDismiss: () -> Unit, onConfirm: () -> Unit) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = title,
        message = message,
        buttonLayout = AlertButtonLayout.Stacked,
        buttons = listOf(
            AlertButton(action, { onDismiss(); onConfirm() }, AlertButtonRole.Destructive),
            AlertButton("Cancel", onDismiss, AlertButtonRole.Cancel),
        ),
    )
}

@Composable
internal fun DriveCodeDialog(code: String, onOpen: () -> Unit, onCancel: () -> Unit) {
    AlertDialog(
        onDismissRequest = onCancel,
        title = "Connect Google Drive",
        buttonLayout = AlertButtonLayout.Stacked,
        buttons = listOf(
            AlertButton("Copy code and open Google", onOpen),
            AlertButton("Cancel", onCancel, AlertButtonRole.Cancel),
        ),
    ) {
        Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) { DeviceCode("Enter this code on Google", code) }
    }
}

internal fun Context.open(url: String): Boolean = try {
    startActivity(Intent(Intent.ACTION_VIEW, url.toUri()))
    true
} catch (_: ActivityNotFoundException) {
    Toast.makeText(this, "No app can open this link", Toast.LENGTH_LONG).show()
    false
}

private fun Context.versionName() = packageManager.getPackageInfo(packageName, 0).versionName ?: "dev"
