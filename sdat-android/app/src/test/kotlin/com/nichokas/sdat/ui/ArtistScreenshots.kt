package com.nichokas.sdat.ui

import com.nichokas.sdat.core.PageLoad
import kotlinx.coroutines.MainScope
import org.junit.Test
import org.robolectric.annotation.Config
import uniffi.tonearm_ffi.Artist
import uniffi.tonearm_ffi.ArtistOverview

@Config(qualifiers = "w412dp-h915dp-xhdpi")
class ArtistScreenshots : PlaybackScreenshots() {
    private val tracks = listOf(SampleArt.alpenglow, SampleArt.queue[0], SampleArt.queue[5], SampleArt.queue[1], SampleArt.queue[3])

    private fun artist(screen: String, dark: Boolean, name: String = "June Atlas", picture: String? = SampleArt.PORTRAIT, loaded: Boolean = true) = appPage(screen, dark) {
        val overview = ArtistOverview(Artist("1", name, picture, bio = "", followers = 0), tracks, emptyList())
        ArtistPage(name, picture, if (loaded) PageLoad.Ready(overview) else PageLoad.Loading, MoreTopTracks("1", MainScope()), onRetry = {}) {
            FollowButton(on = false, enabled = true) {}
        }
    }

    @Test fun dark() = artist("artist-dark", dark = true)
    @Test fun light() = artist("artist-light", dark = false)
    @Test fun longName() = artist("artist-long-name-light", dark = false, name = "The Saltmarsh Radio Philharmonic Orchestra")
    @Test fun withoutPicture() = artist("artist-no-picture-dark", dark = true, picture = null)
    @Test fun loading() = artist("artist-loading-dark", dark = true, loaded = false)
    @Test @Config(qualifiers = "w360dp-h640dp-xhdpi") fun small() = artist("artist-small-dark", dark = true)
}
