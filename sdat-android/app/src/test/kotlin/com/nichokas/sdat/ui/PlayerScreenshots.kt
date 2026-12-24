package com.nichokas.sdat.ui

import org.junit.Test
import org.robolectric.annotation.Config
import uniffi.tonearm_ffi.Track

@Config(qualifiers = "w412dp-h915dp-xhdpi")
class PlayerScreenshots : PlaybackScreenshots() {
    private fun player(name: String, dark: Boolean, track: Track = SampleArt.alpenglow) =
        restore(track).let { playerPage(name, dark, it) { NowPlayingPage(it, it.track!!, {}, {}) } }

    private fun queue(name: String, dark: Boolean) =
        restore(SampleArt.alpenglow, shuffle = true).let { playerPage(name, dark, it) { QueuePage(it) } }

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
    @Test fun queueDark() = queue("queue-dark", dark = true)
    @Test fun queueLight() = queue("queue-light", dark = false)

    @Test @Config(qualifiers = "w360dp-h640dp-xhdpi") fun playerSmallDark() = player("player-small-dark", dark = true)
    @Test @Config(qualifiers = "w360dp-h640dp-xhdpi") fun playerSmallLight() = player("player-small-light", dark = false)
    @Test @Config(qualifiers = "w360dp-h640dp-xhdpi") fun queueSmallDark() = queue("queue-small-dark", dark = true)
}
