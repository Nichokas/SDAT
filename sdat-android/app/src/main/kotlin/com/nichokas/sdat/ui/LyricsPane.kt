package com.nichokas.sdat.ui

import androidx.compose.animation.animateColorAsState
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
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nichokas.sdat.core.Live
import com.nichokas.sdat.core.PageLoad
import com.nichokas.sdat.core.Playback
import com.nichokas.sdat.core.friendlyMessage
import com.nichokas.sdat.ui.kit.Button
import com.nichokas.sdat.ui.kit.ButtonSize
import com.nichokas.sdat.ui.kit.SdatTheme
import com.nichokas.sdat.ui.kit.SdatType
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import uniffi.tonearm_ffi.LyricLine
import uniffi.tonearm_ffi.Lyrics
import uniffi.tonearm_ffi.lyrics

/** The last few tracks' lyrics, null for a track without any. Touched only on the main thread. */
internal class LyricsCache(private val fetch: suspend (String) -> Lyrics? = { lyrics(it) }) {
    private val known = object : LinkedHashMap<String, Lyrics?>(16, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, Lyrics?>) = size > 8
    }

    fun cached(trackId: String): PageLoad<Lyrics?> = if (trackId in known) PageLoad.Ready(known[trackId]) else PageLoad.Loading

    suspend fun load(trackId: String): PageLoad<Lyrics?> = try {
        PageLoad.Ready(if (trackId in known) known[trackId] else fetch(trackId).also { known[trackId] = it })
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        PageLoad.Failed(friendlyMessage(e))
    }

    companion object {
        val shared = LyricsCache()
    }
}

/** The line sung at [position], or -1 before the first. */
internal fun currentLine(lines: List<LyricLine>, position: Double): Int = lines.indexOfLast { it.startSecs <= position }

/** The position moves in steps of 0.25 s, so without a lead a line would light up late. */
private const val LEAD_SECS = 0.25

/** How long a manual scroll holds off the automatic one. */
private const val FOLLOW_AGAIN_MS = 4_000L

/** The playing track's lyrics; timed ones follow the song, and a tap on a line seeks to it. */
@Composable
internal fun LyricsPane(playback: Playback, trackId: String, modifier: Modifier = Modifier, cache: LyricsCache = LyricsCache.shared) {
    var attempt by remember(trackId) { mutableIntStateOf(0) }
    // A new track drops this state and cancels its load, so a late answer has nowhere to land.
    var state by remember(trackId) { mutableStateOf(cache.cached(trackId)) }
    LaunchedEffect(trackId, attempt) {
        if (state !is PageLoad.Ready) state = cache.load(trackId)
    }
    Box(modifier, contentAlignment = Alignment.Center) {
        when (val s = state) {
            PageLoad.Loading -> LyricsSkeleton()
            is PageLoad.Failed -> Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Text(s.message, style = SdatType.body, color = SdatTheme.colors.secondaryContent, textAlign = TextAlign.Center)
                Button({ state = PageLoad.Loading; attempt++ }, size = ButtonSize.Medium) { Text("Retry") }
            }
            is PageLoad.Ready -> when (val lyrics = s.value) {
                null -> Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    SdatIcon("quote.bubble", null, size = 36.dp, tint = SdatTheme.colors.tertiaryContent)
                    Text("No lyrics for this song", style = SdatType.body, color = SdatTheme.colors.secondaryContent)
                }
                is Lyrics.Plain -> Text(
                    lyrics.text,
                    Modifier.fillMaxSize().fadingEdges().verticalScroll(rememberScrollState()).padding(vertical = 28.dp),
                    style = SdatType.title3.copy(lineHeight = 32.sp),
                    fontWeight = FontWeight.SemiBold,
                )
                is Lyrics.Synced -> SyncedLyrics(playback, lyrics.lines)
            }
        }
    }
}

@Composable
private fun SyncedLyrics(playback: Playback, lines: List<LyricLine>) {
    // Read here alone, so a position tick recomposes nothing until the line changes.
    val current by remember(playback, lines) { derivedStateOf { currentLine(lines, playback.position + LEAD_SECS) } }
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
            // A row scrolled to the start rests below this padding, which keeps the current line in the upper third.
            contentPadding = PaddingValues(top = maxHeight * 0.25f, bottom = maxHeight * 0.6f),
        ) {
            itemsIndexed(lines) { i, line ->
                LyricRow(line, i == current) {
                    if (!Live.playbackLocked) {
                        if (!Live.userSeek(line.startSecs)) playback.seek(line.startSecs)
                        following = true
                    }
                }
            }
        }
    }
}

@Composable
private fun LyricRow(line: LyricLine, current: Boolean, onClick: () -> Unit) {
    val colors = SdatTheme.colors
    val color by animateColorAsState(if (current) colors.content else colors.secondaryContent.copy(alpha = 0.65f), tween(300), label = "lyric")
    val pause = line.text.isEmpty()
    Text(
        if (pause) "♪" else line.text,
        Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
            .clickable(enabled = !Live.playbackLocked, onClickLabel = "Play from here", onClick = onClick)
            .semantics { selected = current }
            .padding(vertical = 8.dp),
        color = color,
        style = SdatType.title2.copy(fontSize = 24.sp, lineHeight = 31.sp),
        fontWeight = FontWeight.Bold,
    )
}

@Composable
private fun LyricsSkeleton() {
    Column(Modifier.fillMaxSize().padding(top = 40.dp), verticalArrangement = Arrangement.spacedBy(22.dp)) {
        for (width in listOf(0.8f, 0.6f, 0.9f, 0.5f)) Skeleton(Modifier.fillMaxWidth(width), height = 22.dp, radius = 8.dp)
    }
}

/** Fades the content out towards the top and bottom edges. */
private fun Modifier.fadingEdges() = graphicsLayer(compositingStrategy = CompositingStrategy.Offscreen).drawWithContent {
    drawContent()
    drawRect(Brush.verticalGradient(0f to Color.Transparent, 0.12f to Color.Black, 0.8f to Color.Black, 1f to Color.Transparent), blendMode = BlendMode.DstIn)
}
