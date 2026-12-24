package com.nichokas.sdat.ui

import com.nichokas.sdat.core.Route
import org.junit.Test
import org.robolectric.annotation.Config

@Config(qualifiers = "w412dp-h915dp-xhdpi")
class CollectionScreenshots : PlaybackScreenshots() {
    private val recent = listOf(
        ShelfItem("1", "When the Light Fades", "June Atlas", SampleArt.SUNSET, Route.Album("1")),
        ShelfItem("2", "June Atlas", "Artist", SampleArt.PORTRAIT, Route.Artist("2"), round = true),
        ShelfItem("3", "Longshore", "Saltmarsh Radio", SampleArt.TEAL, Route.Album("3")),
        ShelfItem("4", "Signal", "Kilohertz", SampleArt.BLUE, Route.Album("4")),
    )

    private fun collection(name: String, dark: Boolean) = appPage(name, dark) { CollectionPage(recent, null, refreshing = false) {} }

    @Test fun dark() = collection("collection-dark", dark = true)
    @Test fun light() = collection("collection-light", dark = false)
    @Test @Config(qualifiers = "w360dp-h640dp-xhdpi") fun small() = collection("collection-small-dark", dark = true)
}
