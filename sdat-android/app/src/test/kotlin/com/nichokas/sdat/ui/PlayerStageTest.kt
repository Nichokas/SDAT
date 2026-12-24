package com.nichokas.sdat.ui

import androidx.activity.ComponentDialog
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipe
import com.nichokas.sdat.core.Accent
import com.nichokas.sdat.ui.kit.SdatTheme
import org.junit.Assert.assertEquals
import org.junit.Test
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowDialog

@Config(qualifiers = "w412dp-h915dp-xhdpi")
class PlayerStageTest : PlaybackScreenshots() {
    private var dismissed = 0

    private fun page() = restore(SampleArt.alpenglow).also {
        compose.setContent {
            SdatTheme(Accent.Blue, isDark = true) {
                CompositionLocalProvider(LocalTrackPlayer provides it) { NowPlayingPage(it, it.track!!, { dismissed++ }) }
            }
        }
    }

    private fun button(label: String) = compose.onNodeWithContentDescription(label)

    private fun drag(fromX: Float, toX: Float) {
        compose.onRoot().performTouchInput { swipe(Offset(width * fromX, height * 0.3f), Offset(width * toX, height * 0.3f)) }
        compose.waitForIdle()
    }

    @Test fun aSwipeOpensTheQueueAndTheOppositeOneClosesIt() {
        page()
        button("Queue").assertIsNotSelected()
        drag(0.8f, 0.3f)
        button("Queue").assertIsSelected()
        compose.onNodeWithText("Paper Lanterns").assertIsDisplayed()
        drag(0.3f, 0.8f)
        button("Queue").assertIsNotSelected()
        compose.onNodeWithText("Paper Lanterns").assertDoesNotExist()
    }

    @Test fun theControlsStayPutWhileAPaneIsOpen() {
        page()
        fun tops() = listOf("Play", "Favourite", "Unfavourite", "Queue").mapNotNull { label ->
            runCatching { button(label).getUnclippedBoundsInRoot().top }.getOrNull()
        }
        val before = tops()
        assertEquals(3, before.size)
        button("Queue").performClick()
        compose.waitForIdle()
        assertEquals(before, tops())
    }

    @Test fun backClosesThePaneBeforeThePlayer() {
        val playback = restore(SampleArt.alpenglow)
        compose.setContent {
            SdatTheme(Accent.Blue, isDark = true) {
                CompositionLocalProvider(LocalTrackPlayer provides playback) { PlayerSheet(playback) { dismissed++ } }
            }
        }
        button("Queue").performClick()
        button("Queue").assertIsSelected()
        fun back() {
            compose.runOnUiThread { (ShadowDialog.getLatestDialog() as ComponentDialog).onBackPressedDispatcher.onBackPressed() }
            compose.waitForIdle()
        }
        back()
        button("Queue").assertIsNotSelected()
        assertEquals(0, dismissed)
        back()
        assertEquals(1, dismissed)
    }
}
