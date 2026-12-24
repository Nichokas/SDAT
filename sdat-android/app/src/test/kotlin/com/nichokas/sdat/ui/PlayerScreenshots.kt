package com.nichokas.sdat.ui

import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.performClick
import com.nichokas.sdat.core.Repeat
import org.junit.Test
import org.robolectric.annotation.Config
import uniffi.tonearm_ffi.Track

@Config(qualifiers = "w412dp-h915dp-xhdpi")
class PlayerScreenshots : PlaybackScreenshots() {
    private fun player(name: String, dark: Boolean, track: Track = SampleArt.alpenglow, act: () -> Unit = {}) =
        restore(track).let { playerPage(name, dark, it, act) { NowPlayingPage(it, it.track!!, {}, LyricsCache { SampleArt.lyrics }) } }

    private fun queue(name: String, dark: Boolean, shuffle: Boolean = false, repeat: Repeat = Repeat.Off) =
        restore(SampleArt.alpenglow, shuffle, repeat).let { playerPage(name, dark, it, { tap("Queue") }) { NowPlayingPage(it, it.track!!, {}, LyricsCache { SampleArt.lyrics }) } }

    private fun tap(label: String) {
        compose.onNodeWithContentDescription(label).performClick()
    }

    /** The cover on its way to the title, [ms] after a tap on [label]. */
    private fun midway(name: String, label: String, ms: Long) = player(name, dark = true) {
        compose.mainClock.autoAdvance = false
        tap(label)
        compose.mainClock.advanceTimeBy(ms)
    }

    @Test fun playerDark() = player("player-dark", dark = true)
    @Test fun playerLight() = player("player-light", dark = false)
    @Test fun playerBlackCoverDark() = player("player-black-cover-dark", dark = true, SampleArt.blackCoil)
    @Test fun playerBlackCoverLight() = player("player-black-cover-light", dark = false, SampleArt.blackCoil)
    @Test fun playerTealDark() = player("player-teal-dark", dark = true, SampleArt.queue[1])
    @Test fun playerLightCoverDark() = player("player-light-cover-dark", dark = true, SampleArt.queue[2])
    @Test fun playerBlueDark() = player("player-blue-dark", dark = true, SampleArt.queue[3])
    @Test fun playerBlueLight() = player("player-blue-light", dark = false, SampleArt.queue[3])
    @Test fun playerGreyDark() = player("player-grey-dark", dark = true, SampleArt.queue[4])
    @Test @Config(qualifiers = "w800dp-h400dp-land-xhdpi") fun playerLandscapeDark() = player("player-landscape-dark", dark = true)
    @Test @Config(qualifiers = "w360dp-h640dp-xhdpi") fun playerSmallDark() = player("player-small-dark", dark = true)
    @Test @Config(qualifiers = "w360dp-h640dp-xhdpi") fun playerSmallLight() = player("player-small-light", dark = false)

    @Test fun lyricsMidway() = midway("player-to-lyrics-midway-dark", "Lyrics", 130)
    @Test fun queueStarting() = midway("player-to-queue-early-dark", "Queue", 65)
    @Test fun queueMidway() = midway("player-to-queue-midway-dark", "Queue", 130)
    @Test fun queueEnding() = midway("player-to-queue-late-dark", "Queue", 230)

    @Test fun queueDark() = queue("queue-dark", dark = true)
    @Test fun queueLight() = queue("queue-light", dark = false)
    @Test fun queueShuffleDark() = queue("queue-shuffle-dark", dark = true, shuffle = true)
    @Test fun queueRepeatOneDark() = queue("queue-repeat-one-dark", dark = true, repeat = Repeat.One)
    @Test fun queueBothLight() = queue("queue-shuffle-repeat-light", dark = false, shuffle = true, repeat = Repeat.All)
    @Test @Config(qualifiers = "w360dp-h640dp-xhdpi") fun queueSmallDark() = queue("queue-small-dark", dark = true, shuffle = true)
    @Test @Config(qualifiers = "w800dp-h400dp-land-xhdpi") fun queueLandscapeDark() = queue("queue-landscape-dark", dark = true)
}
