package com.nichokas.sdat.ui

import android.view.View
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasScrollToIndexAction
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.unit.dp
import androidx.core.graphics.Insets
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import com.nichokas.sdat.core.Route
import org.junit.Test
import org.robolectric.annotation.Config

@Config(qualifiers = "w412dp-h915dp-xhdpi")
class DetailScreenshots : PlaybackScreenshots() {
    private fun album(
        name: String,
        dark: Boolean,
        cover: String? = SampleArt.SUNSET,
        title: String = "When the Light Fades",
        artist: String = "June Atlas",
        mosaic: List<String> = emptyList(),
        scroll: Int = 0,
    ) {
        lateinit var view: View
        appPage(name, dark, playing = SampleArt.alpenglow, act = {
            // A phone's status bar, which Robolectric leaves out.
            val bars = with(compose.density) { Insets.of(0, 32.dp.roundToPx(), 0, 0) }
            compose.runOnUiThread { ViewCompat.dispatchApplyWindowInsets(view.rootView, WindowInsetsCompat.Builder().setInsets(WindowInsetsCompat.Type.statusBars(), bars).build()) }
            compose.waitForIdle()
            if (scroll > 0) {
                val by = with(compose.density) { scroll.dp.toPx() }
                compose.onNode(hasScrollToIndexAction()).performSemanticsAction(SemanticsActions.ScrollBy) { it(0f, by) }
            }
        }) {
            view = LocalView.current
            DetailPage(
                title = title,
                subtitle = "$artist · 2026",
                subtitleRoute = Route.Artist("1"),
                cover = cover,
                mosaic = mosaic,
                tracks = listOf(SampleArt.alpenglow) + SampleArt.queue + SampleArt.queue,
                loadingMore = false,
                footer = "17 songs, 1 hour 9 minutes",
                favourite = null,
                numbered = true,
                ownPlaylistId = null,
                onRemoved = {},
            )
        }
    }

    @Test fun albumDark() = album("album-dark", dark = true)
    @Test fun albumLight() = album("album-light", dark = false)
    @Test fun albumBlackCoverDark() = album("album-black-cover-dark", dark = true, SampleArt.BLACK, "Black Coil", "Iron Vale")
    @Test fun albumBlackCoverLight() = album("album-black-cover-light", dark = false, SampleArt.BLACK, "Black Coil", "Iron Vale")
    @Test fun albumLightCoverDark() = album("album-light-cover-dark", dark = true, SampleArt.LIGHT, "Forms", "Studio Nord")
    @Test fun albumLightCoverLight() = album("album-light-cover-light", dark = false, SampleArt.LIGHT, "Forms", "Studio Nord")
    @Test fun albumTealLight() = album("album-teal-light", dark = false, SampleArt.TEAL, "Longshore", "Saltmarsh Radio")
    @Test fun albumLongTitle() = album("album-long-title-dark", dark = true, SampleArt.TEAL, "Every Harbour Light We Counted on the Way Back Home (Live at the Saltmarsh, 2025)", "Saltmarsh Radio")
    @Test fun albumLeaving() = album("album-scrolling-dark", dark = true, scroll = 290)
    @Test fun albumScrolled() = album("album-scrolled-light", dark = false, scroll = 420)
    @Test fun albumEnd() = album("album-end-light", dark = false, scroll = 5000)
    @Test fun theBarTakesTheTitleOnceTheBigOneIsGone() {
        album("album-title-in-place-dark", dark = true)
        val titles = compose.onAllNodesWithText("When the Light Fades")
        titles.assertCountEquals(1)
        compose.onNode(hasScrollToIndexAction()).performScrollToIndex(5)
        titles.assertCountEquals(1)
        titles.onFirst().assertIsDisplayed()
    }
    @Test fun playlistMosaic() = album("playlist-mosaic-dark", dark = true, cover = null, title = "Night Drive", artist = "My playlist", mosaic = listOf(SampleArt.SUNSET, SampleArt.TEAL, SampleArt.BLUE, SampleArt.LIGHT))
    @Test fun playlistWithoutCover() = album("playlist-no-cover-dark", dark = true, cover = null, title = "Night Drive", artist = "My playlist")
    @Test @Config(qualifiers = "w360dp-h640dp-xhdpi") fun albumSmall() = album("album-small-dark", dark = true)
    @Test @Config(qualifiers = "w800dp-h400dp-land-xhdpi") fun albumLandscape() = album("album-landscape-dark", dark = true)
    @Test fun loading() = appPage("album-loading-dark", dark = true) { DetailLoading() }
}
