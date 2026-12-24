package com.nichokas.sdat.ui

import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeUp
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.awaitCancellation
import org.junit.Assert.assertEquals
import org.junit.Test
import org.robolectric.annotation.Config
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
