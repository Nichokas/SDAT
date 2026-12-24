package com.nichokas.sdat.ui

import com.nichokas.sdat.core.Route
import org.junit.Test
import org.robolectric.annotation.Config

@Config(qualifiers = "w412dp-h915dp-xhdpi")
class DetailScreenshots : PlaybackScreenshots() {
    private fun album(name: String, dark: Boolean, cover: String = SampleArt.SUNSET, title: String = "When the Light Fades", artist: String = "June Atlas") =
        appPage(name, dark, playing = SampleArt.alpenglow) {
            DetailPage(
                title = title,
                subtitle = "$artist · 2026",
                subtitleRoute = Route.Artist("1"),
                cover = cover,
                mosaic = emptyList(),
                tracks = listOf(SampleArt.alpenglow) + SampleArt.queue,
                loadingMore = false,
                footer = "9 songs, 38 minutes",
                favourite = null,
                numbered = true,
                ownPlaylistId = null,
                onRemoved = {},
            )
        }

    @Test fun albumDark() = album("album-dark", dark = true)
    @Test fun albumLight() = album("album-light", dark = false)
    @Test fun albumBlackCoverDark() = album("album-black-cover-dark", dark = true, SampleArt.BLACK, "Black Coil", "Iron Vale")
    @Test fun albumTealLight() = album("album-teal-light", dark = false, SampleArt.TEAL, "Longshore", "Saltmarsh Radio")
    @Test @Config(qualifiers = "w360dp-h640dp-xhdpi") fun albumSmall() = album("album-small-dark", dark = true)
}
