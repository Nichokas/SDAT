package com.nichokas.sdat.ui

import android.animation.ValueAnimator
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.nichokas.sdat.R
import com.nichokas.sdat.core.Chrome
import com.nichokas.sdat.core.Connectivity
import com.nichokas.sdat.core.Live
import com.nichokas.sdat.core.OfflineService
import com.nichokas.sdat.core.Preferences
import com.nichokas.sdat.core.Secrets
import com.nichokas.sdat.core.offlineServices
import com.nichokas.sdat.ui.kit.Raised
import com.nichokas.sdat.ui.kit.SdatTheme
import kotlinx.coroutines.delay
import uniffi.tonearm_ffi.serviceHealth

/** The services SDAT can't reach right now, docked at the left edge; gone while everything is online. */
@Composable
fun OfflinePill(prefs: Preferences, secrets: Secrets, modifier: Modifier = Modifier) {
    // The core only records failures; polling it once a second is a few atomic loads.
    val health by produceState(serviceHealth()) {
        while (true) {
            value = serviceHealth()
            delay(1_000)
        }
    }
    val offline = offlineServices(
        Connectivity.online,
        health,
        Live.peerOffline,
        lastFm = prefs.scrobbleLastFm && secrets.lastFmUser != null,
        listenBrainz = prefs.scrobbleListenBrainz && secrets.has(Secrets.LISTENBRAINZ_TOKEN),
    )
    // The last services stay drawn while the pill slides away.
    var shown by remember { mutableStateOf(offline) }
    LaunchedEffect(offline) { if (offline.isNotEmpty()) shown = offline }
    AnimatedVisibility(
        offline.isNotEmpty(),
        modifier,
        enter = fadeIn() + slideInHorizontally { -it },
        exit = fadeOut() + slideOutHorizontally { -it },
    ) {
        val red = SdatTheme.colors.destructive
        val pulse = blink(true)
        val names = shown.joinToString { it.label }
        Raised(shape = RoundedCornerShape(topEnd = 18.dp, bottomEnd = 18.dp)) {
            Column(
                Modifier.clickable(onClickLabel = "Show offline services", role = Role.Button) { Chrome.flash("Offline: $names") }
                    .semantics { contentDescription = "Offline: $names" }
                    .padding(start = 8.dp, end = 10.dp, top = 12.dp, bottom = 12.dp),
                verticalArrangement = Arrangement.spacedBy(14.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                for (s in shown) ServiceGlyph(s, red, Modifier.graphicsLayer { alpha = pulse() }.slashed(red))
            }
        }
    }
}

@Composable
private fun ServiceGlyph(service: OfflineService, tint: Color, modifier: Modifier) {
    val drawable = when (service) {
        OfflineService.Tidal -> R.drawable.ic_tidal
        OfflineService.LastFm -> R.drawable.ic_lastfm
        OfflineService.ListenBrainz -> R.drawable.ic_listenbrainz
        OfflineService.ListenTogether -> return SdatIcon("dot.radiowaves.left.and.right", null, modifier, size = 20.dp, tint = tint)
    }
    Icon(painterResource(drawable), null, modifier.size(20.dp), tint)
}

/** A gentle red-alert pulse as an alpha to read in a graphics layer; steady when [on] is false or animations are off. */
@Composable
internal fun blink(on: Boolean): () -> Float {
    if (!on || !ValueAnimator.areAnimatorsEnabled()) return { 1f }
    val alpha = rememberInfiniteTransition(label = "blink").animateFloat(1f, 0.35f, infiniteRepeatable(tween(900), RepeatMode.Reverse), label = "blink alpha")
    return { alpha.value }
}
