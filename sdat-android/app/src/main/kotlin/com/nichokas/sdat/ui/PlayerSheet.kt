package com.nichokas.sdat.ui

import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.media.MediaRouter2
import android.os.Build
import android.view.HapticFeedbackConstants
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.ContentTransform
import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.expandHorizontally
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkHorizontally
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableDoubleStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nichokas.sdat.core.Chrome
import com.nichokas.sdat.core.Favs
import com.nichokas.sdat.core.Fmt
import com.nichokas.sdat.core.Live
import com.nichokas.sdat.core.Origin
import com.nichokas.sdat.core.Playback
import com.nichokas.sdat.core.Route
import com.nichokas.sdat.core.artistLine
import com.nichokas.sdat.core.badgeText
import com.nichokas.sdat.core.coverUrl
import com.nichokas.sdat.core.coverUrlLarge
import com.nichokas.sdat.core.displayTitle
import com.nichokas.sdat.ui.kit.BottomSheet
import com.nichokas.sdat.ui.kit.MenuAction
import com.nichokas.sdat.ui.kit.PopupMenu
import com.nichokas.sdat.ui.kit.SdatTheme
import com.nichokas.sdat.ui.kit.SdatType
import com.nichokas.sdat.ui.kit.Slider
import com.nichokas.sdat.ui.kit.capsule
import com.nichokas.sdat.ui.kit.menuAnchor
import kotlinx.coroutines.launch
import uniffi.tonearm_ffi.Track

/** The full player, in a theme seeded from the playing cover; swipe left, or tap the queue button, for the queue. */
@Composable
fun PlayerSheet(playback: Playback, onDismiss: () -> Unit) = CoverTheme(playback.track?.album?.coverUrl) {
    BottomSheet(onDismissRequest = onDismiss, title = "Now Playing") {
        val track = playback.track ?: return@BottomSheet
        val pager = rememberPagerState { 2 }
        val scope = rememberCoroutineScope()
        HorizontalPager(pager, Modifier.fillMaxSize().navigationBarsPadding()) { page ->
            if (page == 0) {
                NowPlayingPage(playback, track, onDismiss, showQueue = { scope.launch { pager.animateScrollToPage(1) } })
            } else {
                QueuePage(playback)
            }
        }
    }
}

@Composable
internal fun NowPlayingPage(playback: Playback, track: Track, onDismiss: () -> Unit, showQueue: () -> Unit, lyrics: LyricsCache = LyricsCache.shared) {
    val colors = SdatTheme.colors
    var showLyrics by rememberSaveable { mutableStateOf(false) }
    var forward by remember { mutableStateOf(true) }
    val view = LocalView.current
    val scope = rememberCoroutineScope()
    val previousWiggle = remember { Animatable(0f) }
    val nextWiggle = remember { Animatable(0f) }
    LaunchedEffect(track.id) {
        forward = true
        Favs.check(track.id)
    }
    val slide: () -> ContentTransform = {
        val sign = if (forward) 1 else -1
        (slideInHorizontally { sign * it } + fadeIn()) togetherWith (slideOutHorizontally { -sign * it } + fadeOut())
    }
    // A short window (landscape, split screen) can't fit the controls below a weighted cover, so it scrolls instead.
    BoxWithConstraints(Modifier.fillMaxSize()) {
    val compact = maxHeight < 560.dp
    val short = maxHeight < 680.dp
    Column(
        Modifier.fillMaxSize().then(if (compact) Modifier.verticalScroll(rememberScrollState()) else Modifier)
            .padding(horizontal = 24.dp).padding(bottom = 16.dp),
        // The cover takes the width it can; what a tall screen has left goes between the parts, not around the cover.
        verticalArrangement = Arrangement.SpaceBetween,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Header(playback, track, onDismiss)
        BoxWithConstraints(
            Modifier.padding(top = if (short) 8.dp else 16.dp).fillMaxWidth().then(if (compact) Modifier.height(200.dp) else Modifier.weight(1f, fill = false)),
            contentAlignment = Alignment.Center,
        ) {
            val side = minOf(maxWidth, maxHeight)
            val slot = Modifier.size(maxWidth, side)
            Crossfade(showLyrics, label = "lyrics") { lyricsShown ->
                if (lyricsShown) {
                    LyricsPane(playback, track.id, slot, lyrics)
                    return@Crossfade
                }
                Box(slot, contentAlignment = Alignment.Center) {
                    AnimatedContent(track, transitionSpec = { slide() }, contentKey = { it.id }, label = "cover") { t ->
                        val scale by animateFloatAsState(if (playback.playing) 1f else 0.95f, spring(dampingRatio = 0.6f, stiffness = 300f), label = "cover scale")
                        Cover(
                            t.coverUrlLarge,
                            side,
                            Modifier.graphicsLayer { scaleX = scale; scaleY = scale },
                            radius = 28.dp,
                            video = t.album?.coverVideoUrl,
                        )
                    }
                }
            }
        }
        Column(Modifier.padding(top = if (short) 8.dp else 16.dp)) {
            TitleRow(playback, track, slide, showCover = showLyrics)
            Scrubber(playback, Modifier.padding(top = 6.dp))
        }
        // Out of reach of the peer: the controls are struck through in red instead of dimmed.
        val offline = Live.peerOffline
        val slash = colors.destructive.takeIf { offline }
        val transportTint = if (offline) colors.tertiaryContent else colors.content
        Row(horizontalArrangement = Arrangement.spacedBy(28.dp), verticalAlignment = Alignment.CenterVertically) {
            IconTap("backward.fill", "Previous", 36.dp, Modifier.size(64.dp).graphicsLayer {
                alpha = if (Live.isGuest && !offline) 0.4f else 1f
                rotationZ = previousWiggle.value
            }, tint = transportTint, slash = slash) {
                if (!Live.guestRefuses()) {
                    view.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
                    scope.launch {
                        previousWiggle.snapTo(-12f)
                        previousWiggle.animateTo(0f, spring(dampingRatio = 0.3f, stiffness = 600f))
                    }
                    val before = playback.track?.id
                    playback.previous()
                    // A restart (seek to 0) keeps the track, so the next change must still slide forward.
                    if (playback.track?.id != before) forward = false
                }
            }
            val toggleTint = if (offline) colors.tertiaryContent else colors.sheet
            Box(
                Modifier.size(if (short) 72.dp else 84.dp).alpha(if (Live.playbackLocked && !offline) 0.4f else 1f)
                    .clip(RoundedCornerShape(28.dp))
                    .background(if (offline) colors.fill else colors.content)
                    .semantics { contentDescription = if (playback.playing) "Pause" else "Play" }
                    .clickable(onClickLabel = if (playback.playing) "Pause" else "Play", role = Role.Button) { Live.userToggle() },
                contentAlignment = Alignment.Center,
            ) {
                if (playback.loading) {
                    CircularProgressIndicator(color = toggleTint)
                } else {
                    Crossfade(playback.playing, label = "play control") { playing ->
                        SdatIcon(if (playing) "pause.fill" else "play.fill", null, slash?.let { Modifier.slashed(it) } ?: Modifier, size = 40.dp, tint = toggleTint)
                    }
                }
            }
            IconTap("forward.fill", "Next", 36.dp, Modifier.size(64.dp).graphicsLayer {
                alpha = if (Live.playbackLocked && !offline) 0.4f else 1f
                rotationZ = nextWiggle.value
            }, tint = transportTint, slash = slash) {
                if (!Live.playbackLocked) {
                    view.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
                    scope.launch {
                        nextWiggle.snapTo(12f)
                        nextWiggle.animateTo(0f, spring(dampingRatio = 0.3f, stiffness = 600f))
                    }
                }
                forward = true
                Live.userNext()
            }
        }
        Row(
            Modifier.padding(top = if (short) 12.dp else 16.dp).fillMaxWidth().height(56.dp).clip(capsule).background(colors.fill).padding(horizontal = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            val context = LocalContext.current
            val action = Modifier.weight(1f)
            IconTap(
                "quote.bubble",
                "Lyrics",
                24.dp,
                action.semantics { selected = showLyrics }.then(if (showLyrics) Modifier.clip(capsule).background(colors.accent) else Modifier),
                tint = if (showLyrics) colors.onAccent else colors.secondaryContent,
            ) { showLyrics = !showLyrics }
            IconTap("airplayaudio", "Audio output", 24.dp, action, tint = colors.secondaryContent) {
                if (!showOutputSwitcher(context)) Chrome.flash("Couldn't open the audio output picker")
            }
            LiveButton(24.dp, if (Live.active) colors.accent else colors.secondaryContent, action)
            IconTap("list.bullet", "Queue", 24.dp, action, tint = colors.secondaryContent, onClick = showQueue)
        }
    }
    }
}

internal fun interpolatedPosition(
    anchorPosition: Double,
    elapsedSecs: Double,
    duration: Double,
    advancing: Boolean,
): Double {
    if (!advancing) return anchorPosition
    val dt = elapsedSecs.coerceIn(0.0, 0.5)
    return (anchorPosition + dt).coerceAtMost(maxOf(duration, anchorPosition))
}

/** Isolates vsync scrubber interpolation so NowPlayingPage doesn't recompose while playing. */
@Composable
private fun Scrubber(playback: Playback, modifier: Modifier = Modifier) {
    // A new queue entry, even of the same track, drops the slider and any drag on it, so a release can't seek it to the old one's place.
    key(playback.entry) {
        var scrub by remember { mutableStateOf<Double?>(null) }
        var dragEnd by remember { mutableStateOf<Double?>(null) }
        val locked = Live.playbackLocked
        // Slider keys pointerInput on enabled and valueRange: clear scrub if a lock or track change cancels the drag, and freeze the range while dragging.
        LaunchedEffect(locked) {
            if (locked) {
                scrub = null
                dragEnd = null
            }
        }
        LaunchedEffect(playback.track?.id) {
            scrub = null
            dragEnd = null
        }
        val advancing = playback.playing && !playback.loading && scrub == null
        var shown by remember { mutableDoubleStateOf(playback.position) }
        LaunchedEffect(playback.position, playback.entry, advancing) {
            val base = playback.position
            shown = base
            if (!advancing) return@LaunchedEffect
            val startNs = withFrameNanos { it }
            while (true) {
                withFrameNanos { now ->
                    shown = interpolatedPosition(base, (now - startNs) / 1e9, playback.duration, advancing = true)
                }
            }
        }
        val end = dragEnd ?: maxOf(playback.duration, 1.0)
        val displayed = if (locked) shown else scrub ?: shown
        // The quality's touch target reaches under the slider's, so its text can sit close to the bar.
        Column(modifier, verticalArrangement = Arrangement.spacedBy((-6).dp)) {
            Slider(
                value = displayed.coerceIn(0.0, end).toFloat(),
                onValueChange = {
                    if (!Live.playbackLocked) {
                        if (dragEnd == null) dragEnd = end
                        scrub = it.toDouble()
                    }
                },
                valueRange = 0f..end.toFloat(),
                enabled = !locked,
                onValueChangeFinished = {
                    scrub?.let {
                        if (!Live.userSeek(it)) {
                            playback.seek(it)
                            shown = playback.position
                        }
                    }
                    scrub = null
                    dragEnd = null
                },
            )
            Box(Modifier.fillMaxWidth()) {
                val digits = SdatType.caption1.copy(fontFeatureSettings = "tnum")
                val secondary = SdatTheme.colors.secondaryContent
                Text(Fmt.time(displayed), Modifier.align(Alignment.CenterStart), style = digits, color = secondary)
                QualityBadge(playback, Modifier.align(Alignment.Center))
                Text("-" + Fmt.time(maxOf(0.0, playback.duration - displayed)), Modifier.align(Alignment.CenterEnd), style = digits, color = secondary)
            }
        }
    }
}

/** Close, where the queue plays from, and the track's menu. */
@Composable
private fun Header(playback: Playback, track: Track, onDismiss: () -> Unit, modifier: Modifier = Modifier) {
    val colors = SdatTheme.colors
    val context = LocalContext.current
    var menuBounds by remember { mutableStateOf<Rect?>(null) }
    var menuOpen by remember { mutableStateOf(false) }
    Row(modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
        CircleTap("chevron.down", "Close player", onClick = onDismiss)
        Column(Modifier.weight(1f), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(2.dp)) {
            val source = playback.source
            if (source != null) {
                Text("Playing from", style = SdatType.caption1, color = colors.secondaryContent, maxLines = 1)
                Text(source, style = SdatType.footnote, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
        CircleTap("ellipsis", "More", Modifier.onGloballyPositioned { menuBounds = it.boundsInRoot() }.menuAnchor(menuOpen)) { menuOpen = true }
    }
    if (menuOpen) {
        val share = MenuAction("Share", "square.and.arrow.up", onClick = {
            val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, "https://tidal.com/track/${track.id}")
            context.startActivity(Intent.createChooser(send, null))
        })
        val items = trackMenuItems(track)
        PopupMenu(
            anchorBounds = menuBounds,
            actions = listOf(share) + items.mapIndexed { i, item -> if (i == 0) item.copy(separatorBefore = true) else item } + sendToMenuItems(),
            title = track.displayTitle,
            onDismiss = { menuOpen = false },
        )
    }
}

@Composable
private fun TitleRow(playback: Playback, track: Track, slide: () -> ContentTransform, showCover: Boolean, modifier: Modifier = Modifier) {
    val colors = SdatTheme.colors
    val fav = Favs.known(track.id) ?: false
    Row(modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        AnimatedVisibility(showCover, enter = fadeIn() + expandHorizontally(), exit = fadeOut() + shrinkHorizontally()) {
            Cover(track.coverUrl, 52.dp, Modifier.padding(end = 12.dp), radius = 12.dp)
        }
        AnimatedContent(track, Modifier.weight(1f).padding(end = 12.dp), transitionSpec = { slide() }, contentKey = { it.id }, label = "title") { t ->
            Column(Modifier.fillMaxWidth()) {
                val album = t.album
                val artist = t.artists.firstOrNull()
                Text(
                    t.displayTitle,
                    (if (album == null) Modifier else Modifier.clickable(onClickLabel = "Go to Album") { leavePlayerFor(Route.Album(album.id)) }).padding(vertical = 4.dp),
                    style = SdatType.title3.copy(fontSize = 24.sp, lineHeight = 30.sp),
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Row(
                    (if (artist == null) Modifier else Modifier.clickable(onClickLabel = "Go to Artist") { leavePlayerFor(Route.Artist(artist.id)) }).padding(vertical = 4.dp),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (playback.origin == Origin.DOWNLOADED && playback.track?.id == t.id) SdatIcon("arrow.down.circle.fill", "Playing downloaded copy", size = 15.dp, tint = colors.secondaryContent)
                    Text(t.artistLine, style = SdatType.body.copy(fontSize = 16.sp), color = colors.secondaryContent, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
        }
        CircleTap(if (fav) "star.fill" else "star", if (fav) "Unfavourite" else "Favourite", tint = if (fav) colors.accent else colors.content) { Favs.set(track.id, !fav) }
    }
}

/** Opens the system's picker for where this app's audio plays, Android's counterpart of AirPlay. */
private fun showOutputSwitcher(context: Context): Boolean {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) return MediaRouter2.getInstance(context).showSystemOutputSwitcher()
    // Android 13 has no API for it; System UI listens for this broadcast, as androidx.mediarouter sends it.
    val intent = Intent("com.android.systemui.action.LAUNCH_MEDIA_OUTPUT_DIALOG").setPackage("com.android.systemui").putExtra("package_name", context.packageName)
    val receivers = context.packageManager.queryBroadcastReceivers(intent, PackageManager.ResolveInfoFlags.of(0))
    if (receivers.none { (it.activityInfo?.applicationInfo?.flags ?: 0) and ApplicationInfo.FLAG_SYSTEM != 0 }) return false
    context.sendBroadcast(intent)
    return true
}

/** The quality playing now; tapping it picks the streaming quality, which applies at once. */
@Composable
private fun QualityBadge(playback: Playback, modifier: Modifier = Modifier) {
    Box(modifier) {
        QualityMenu(playback.streamingQuality, playback::setStreamingQuality) { toggle ->
            Row(
                Modifier.clip(capsule).clickable(onClickLabel = "Maximum quality", role = Role.Button, onClick = toggle)
                    .heightIn(min = 44.dp).padding(horizontal = 14.dp),
                horizontalArrangement = Arrangement.spacedBy(4.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(playback.badge.badgeText, style = SdatType.caption1, fontWeight = FontWeight.SemiBold, color = SdatTheme.colors.secondaryContent, maxLines = 1)
                SdatIcon("chevron.up.chevron.down", null, size = 12.dp, tint = SdatTheme.colors.secondaryContent)
            }
        }
    }
}

@Composable
internal fun IconTap(
    symbol: String,
    label: String,
    size: Dp,
    modifier: Modifier = Modifier,
    tint: Color = SdatTheme.colors.content,
    slash: Color? = null,
    onClick: () -> Unit,
) {
    Box(
        modifier.size(maxOf(size + 20.dp, 44.dp)).clip(CircleShape).clickable(onClickLabel = label, role = Role.Button, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        SdatIcon(symbol, label, slash?.let { Modifier.slashed(it) } ?: Modifier, size = size, tint = tint)
    }
}

/** Opens the Listen Together sheet; struck through and pulsing in red while the peer is out of reach. */
@Composable
internal fun LiveButton(size: Dp, tint: Color, modifier: Modifier = Modifier) {
    val offline = Live.peerOffline
    val red = SdatTheme.colors.destructive
    val pulse = blink(offline)
    IconTap(
        "dot.radiowaves.left.and.right",
        if (offline) "Listen Together, reconnecting" else "Listen Together",
        size,
        modifier.graphicsLayer { alpha = pulse() },
        tint = if (offline) red else tint,
        slash = red.takeIf { offline },
    ) {
        Live.showSheet = true
    }
}

/** A 44 dp circle on the fill colour around a 22 dp icon. */
@Composable
private fun CircleTap(symbol: String, label: String, modifier: Modifier = Modifier, tint: Color = SdatTheme.colors.content, onClick: () -> Unit) {
    Box(
        modifier.size(44.dp).clip(CircleShape).background(SdatTheme.colors.fill).clickable(onClickLabel = label, role = Role.Button, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        SdatIcon(symbol, label, size = 22.dp, tint = tint)
    }
}
