package com.nichokas.sdat.ui

import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.animateScrollBy
import androidx.compose.foundation.interaction.collectIsDraggedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nichokas.sdat.core.Connectivity
import com.nichokas.sdat.core.Live
import com.nichokas.sdat.core.PageLoad
import com.nichokas.sdat.core.Playback
import com.nichokas.sdat.core.friendlyMessage
import com.nichokas.sdat.ui.kit.Button
import com.nichokas.sdat.ui.kit.ButtonSize
import com.nichokas.sdat.ui.kit.SdatTheme
import com.nichokas.sdat.ui.kit.SdatType
import kotlin.math.abs
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import uniffi.tonearm_ffi.LyricLine
import uniffi.tonearm_ffi.Lyrics
import uniffi.tonearm_ffi.lyrics

/** The last few tracks' lyrics, null for a track without any. Touched only on the main thread. */
internal class LyricsCache(private val fetch: suspend (String) -> Lyrics? = { lyrics(it) }) {
    private val known = object : LinkedHashMap<String, Lyrics?>(16, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, Lyrics?>) = size > 8
    }
    private val fetching = Mutex()

    fun cached(trackId: String): PageLoad<Lyrics?> = if (trackId in known) PageLoad.Ready(known[trackId]) else PageLoad.Loading

    suspend fun load(trackId: String): PageLoad<Lyrics?> = try {
        PageLoad.Ready(get(trackId))
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        PageLoad.Failed(friendlyMessage(e))
    }

    /** Has the lyrics at hand for when the pane opens. A failure stays silent: the pane asks again and shows its own. */
    suspend fun preload(trackId: String) {
        try {
            get(trackId)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
        }
    }

    // One at a time, so a pane that opens during the preload waits for its answer instead of asking twice.
    private suspend fun get(trackId: String): Lyrics? = fetching.withLock {
        if (trackId in known) known[trackId] else fetch(trackId).also { known[trackId] = it }
    }

    companion object {
        val shared = LyricsCache()
    }
}

/** The line sung at [position], or -1 before the first. */
internal fun currentLine(lines: List<LyricLine>, position: Double): Int = lines.indexOfLast { it.startSecs <= position }

/** A line starts to light up this early, so it is lit when it is sung. */
private const val LEAD_SECS = 0.15

/** How far a position may fall behind the clock that lit a line before that line is taken back. */
private const val JITTER_SECS = 0.1

/** The longest wait trusted to the clock: positions come every 0.25 s, and none come while playback stalls. */
private const val MAX_WAIT_SECS = 0.5

/** Shows the line sung at [position], then the next one on its time instead of on the tick after it. */
internal suspend fun followLines(lines: List<LyricLine>, position: Double, advancing: Boolean, shown: Int, show: (Int) -> Unit) {
    val at = position + LEAD_SECS
    val line = if (currentLine(lines, at + JITTER_SECS) == shown) shown else currentLine(lines, at)
    show(line)
    val wait = (lines.getOrNull(line + 1) ?: return).startSecs - at
    if (!advancing || wait > MAX_WAIT_SECS) return
    delay((wait * 1000).toLong())
    show(line + 1)
}

/** How long a manual scroll holds off the automatic one. */
private const val FOLLOW_AGAIN_MS = 4_000L

/** Where the current line rests, as a part of the pane's height. */
private const val REST = 0.25f

/** The playing track's lyrics; timed ones follow the song, and a tap on a line seeks to it. */
@Composable
internal fun LyricsPane(playback: Playback, trackId: String, modifier: Modifier = Modifier, cache: LyricsCache = LyricsCache.shared) {
    var attempt by remember(trackId) { mutableIntStateOf(0) }
    // A new track drops this state and cancels its load, so a late answer has nowhere to land.
    var state by remember(trackId) { mutableStateOf(cache.cached(trackId)) }
    // Coming back online tries a failed load again.
    LaunchedEffect(trackId, attempt, Connectivity.online) {
        if (state !is PageLoad.Ready) state = cache.load(trackId)
    }
    // The track is part of the target, so each one starts with its own scroll position.
    Crossfade(trackId to state, modifier, tween(250), label = "lyrics") { (id, s) ->
        when (s) {
            PageLoad.Loading -> LyricsSkeleton()
            is PageLoad.Failed -> Message("wifi.exclamationmark", "Couldn't load the lyrics", s.message) {
                Button({ state = PageLoad.Loading; attempt++ }, size = ButtonSize.Medium) { Text("Retry") }
            }
            is PageLoad.Ready -> when (val lyrics = s.value) {
                null -> Message("quote.bubble", "No lyrics for this song")
                is Lyrics.Plain -> Text(
                    lyrics.text,
                    Modifier.fillMaxSize().fadingEdges().verticalScroll(rememberScrollState()).padding(vertical = 48.dp),
                    style = SdatType.title3.copy(lineHeight = 32.sp, textDirection = TextDirection.Content),
                    fontWeight = FontWeight.SemiBold,
                )
                is Lyrics.Synced -> SyncedLyrics(playback, id, lyrics.lines)
            }
        }
    }
}

@Composable
private fun SyncedLyrics(playback: Playback, trackId: String, lines: List<LyricLine>) {
    var current by remember { mutableIntStateOf(currentLine(lines, playback.position + LEAD_SECS)) }
    LaunchedEffect(playback) {
        snapshotFlow { Triple(playback.track?.id, playback.position, playback.playing && !playback.loading) }
            // While these lines fade out for the next track, its position says nothing about them.
            .filter { (playing) -> playing == trackId }
            .collectLatest { (_, position, advancing) -> followLines(lines, position, advancing, current) { current = it } }
    }
    val list = rememberLazyListState(current.coerceAtLeast(0))
    val dragged by list.interactionSource.collectIsDraggedAsState()
    var following by remember { mutableStateOf(true) }
    LaunchedEffect(dragged) {
        if (dragged) {
            following = false
        } else if (!following) {
            delay(FOLLOW_AGAIN_MS)
            following = true
        }
    }
    LaunchedEffect(current, following) {
        if (!following) return@LaunchedEffect
        val target = current.coerceAtLeast(0)
        val row = list.layoutInfo.visibleItemsInfo.find { it.index == target }
        if (row == null) list.animateScrollToItem(target) else list.animateScrollBy(row.offset.toFloat(), tween(500))
    }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        LazyColumn(
            Modifier.fillMaxSize().fadingEdges(),
            state = list,
            // A row scrolled to the start rests below the top padding.
            contentPadding = PaddingValues(top = maxHeight * REST, bottom = maxHeight * 0.6f),
        ) {
            itemsIndexed(lines) { i, line ->
                LyricRow(line, i == current, lyricAlpha(abs(i - current), following)) {
                    if (!Live.playbackLocked) {
                        if (!Live.userSeek(line.startSecs)) playback.seek(line.startSecs)
                        following = true
                    }
                }
            }
        }
    }
}

/** Lines dim with their distance from the current one, but all read equally well while the user looks through them. */
private fun lyricAlpha(distance: Int, following: Boolean) = when {
    distance == 0 -> 1f
    !following -> 0.65f
    else -> (0.65f - 0.1f * distance).coerceAtLeast(0.3f)
}

@Composable
private fun LyricRow(line: LyricLine, current: Boolean, alpha: Float, onClick: () -> Unit) {
    val shownAlpha by animateFloatAsState(alpha, tween(300), label = "lyric")
    val pause = line.text.isEmpty()
    Text(
        if (pause) "♪" else line.text,
        Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
            .clickable(enabled = !Live.playbackLocked, onClickLabel = "Play from here", onClick = onClick)
            .semantics {
                selected = current
                if (pause) contentDescription = "Instrumental"
            }
            .graphicsLayer { this.alpha = shownAlpha }
            .padding(vertical = 8.dp),
        style = SdatType.title2.copy(fontSize = 24.sp, lineHeight = 31.sp, textDirection = TextDirection.Content),
        fontWeight = FontWeight.Bold,
    )
}

/** Scrolls when large text outgrows a small pane. */
@Composable
private fun Message(icon: String, title: String, detail: String? = null, action: @Composable () -> Unit = {}) {
    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        Column(
            Modifier.verticalScroll(rememberScrollState()),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            SdatIcon(icon, null, size = 36.dp, tint = SdatTheme.colors.tertiaryContent)
            Text(title, style = SdatType.headline, textAlign = TextAlign.Center)
            if (detail != null) Text(detail, style = SdatType.subheadline, color = SdatTheme.colors.secondaryContent, textAlign = TextAlign.Center)
            action()
        }
    }
}

/** Bars where the first lines will be. */
@Composable
private fun LyricsSkeleton() {
    BoxWithConstraints(Modifier.fillMaxSize().clipToBounds().semantics { contentDescription = "Loading lyrics" }) {
        Column(Modifier.padding(top = maxHeight * REST + 12.dp), verticalArrangement = Arrangement.spacedBy(23.dp)) {
            for (width in listOf(0.8f, 0.6f, 0.9f, 0.5f)) Skeleton(Modifier.fillMaxWidth(width), height = 24.dp, radius = 8.dp)
        }
    }
}

/** Fades the content out towards the top and bottom edges. */
private fun Modifier.fadingEdges() = graphicsLayer(compositingStrategy = CompositingStrategy.Offscreen).drawWithContent {
    drawContent()
    drawRect(Brush.verticalGradient(0f to Color.Transparent, 0.12f to Color.Black, 0.8f to Color.Black, 1f to Color.Transparent), blendMode = BlendMode.DstIn)
}
