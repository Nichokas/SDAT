package com.nichokas.sdat.ui

import androidx.compose.foundation.layout.size
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeUp
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.style.ResolvedTextDirection
import androidx.compose.ui.unit.dp
import com.nichokas.sdat.core.Accent
import com.nichokas.sdat.ui.kit.SdatTheme
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test
import org.robolectric.annotation.Config
import uniffi.tonearm_ffi.LyricLine
import uniffi.tonearm_ffi.Lyrics
import uniffi.tonearm_ffi.Track

@Config(qualifiers = "w412dp-h915dp-xhdpi")
class LyricsScreenshots : PlaybackScreenshots() {
    private fun lyrics(name: String, dark: Boolean, track: Track = SampleArt.alpenglow, fetch: suspend (String) -> Lyrics? = { SampleArt.lyrics }) =
        restore(track).let {
            val cache = LyricsCache(fetch)
            playerPage(name, dark, it, act = { compose.onNodeWithContentDescription("Lyrics").performClick() }) { NowPlayingPage(it, it.track!!, {}, {}, cache) }
        }

    @Test fun lyricsDark() = lyrics("lyrics-dark", dark = true)
    @Test fun lyricsLight() = lyrics("lyrics-light", dark = false)
    @Test fun lyricsPlain() = lyrics("lyrics-plain-dark", dark = true) { Lyrics.Plain(SampleArt.lyrics.lines.joinToString("\n") { it.text }) }
    @Test fun lyricsNone() = lyrics("lyrics-none-dark", dark = true) { null }
    @Test fun lyricsFailed() = lyrics("lyrics-failed-light", dark = false) { error("offline") }
    @Test fun lyricsLoading() = lyrics("lyrics-loading-dark", dark = true) { awaitCancellation() }
    @Test @Config(qualifiers = "w360dp-h640dp-xhdpi") fun lyricsSmallDark() = lyrics("lyrics-small-dark", dark = true)
    @Test @Config(qualifiers = "w360dp-h640dp-xhdpi", fontScale = 2f) fun lyricsLargeTextLight() = lyrics("lyrics-large-text-light", dark = false)
    @Test @Config(qualifiers = "w360dp-h640dp-xhdpi", fontScale = 2f) fun lyricsFailedLargeText() = lyrics("lyrics-failed-large-text-dark", dark = true) { error("offline") }

    @Test fun rightToLeftLinesStartOnTheRight() {
        val words = listOf(61.0 to "الضوء الأخير على الجبل", 95.0 to "أرى الطريق كله إلى البيت، والنوافذ كلها تشتعل", 101.0 to "Hold the last of the light")
        lyrics("lyrics-rtl-dark", dark = true) { Lyrics.Synced(words.map { (secs, text) -> LyricLine(secs, text) }) }
        fun direction(text: String): ResolvedTextDirection {
            val layouts = mutableListOf<TextLayoutResult>()
            compose.onNodeWithText(text).performSemanticsAction(SemanticsActions.GetTextLayoutResult) { it(layouts) }
            return layouts.single().getParagraphDirection(0)
        }
        assertEquals(ResolvedTextDirection.Rtl, direction(words[1].second))
        assertEquals(ResolvedTextDirection.Ltr, direction(words[2].second))
    }

    @Test fun aNewTrackStartsFromItsOwnLine() {
        val playback = restore(SampleArt.alpenglow)
        val cache = LyricsCache { id -> Lyrics.Synced(List(40) { LyricLine(it * 3.0, "$id line $it") }) }
        runBlocking { cache.preload("a"); cache.preload("1") }
        var track by mutableStateOf("a")
        compose.setContent { SdatTheme(Accent.Blue, isDark = true) { LyricsPane(playback, track, Modifier.size(360.dp), cache) } }
        compose.onNodeWithText("a line 32").performTouchInput { swipeUp() }
        track = "1"
        compose.waitForIdle()
        compose.onNodeWithText("1 line 32").assertIsSelected()
        assertEquals(90f, compose.onNodeWithText("1 line 32").getUnclippedBoundsInRoot().top.value, 1f)
    }

    @Test fun aTapOnALineSeeksToIt() {
        lyrics("lyrics-seek-dark", dark = true)
        compose.onNodeWithText("Every window burning through").performClick()
        compose.waitForIdle()
        assertEquals(101.0, playback!!.position, 0.01)
        compose.onNodeWithText("Every window burning through").assertIsSelected()
    }

    @Test fun lyricsFollowAgainAWhileAfterAScroll() {
        lyrics("lyrics-scrolled-dark", dark = true)
        val current = compose.onNodeWithText("I can see the whole way home")
        val resting = current.getUnclippedBoundsInRoot().top
        compose.mainClock.autoAdvance = false
        current.performTouchInput { swipeUp(startY = centerY, endY = centerY - 200.dp.toPx()) }
        compose.mainClock.advanceTimeBy(1_500)
        current.assertDoesNotExist()
        compose.mainClock.advanceTimeBy(5_000)
        assertEquals(resting.value, current.getUnclippedBoundsInRoot().top.value, 1f)
    }
}
