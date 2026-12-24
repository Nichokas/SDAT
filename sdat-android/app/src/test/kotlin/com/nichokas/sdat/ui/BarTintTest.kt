package com.nichokas.sdat.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.Color
import com.nichokas.sdat.core.Accent
import com.nichokas.sdat.core.PageKey
import com.nichokas.sdat.ui.kit.SdatTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Test

class BarTintTest : Screenshots() {
    @Test fun theBarTakesAPagesColourOnlyWhileThatPageIsOnTop() {
        val album = PageKey.Pushed(1)
        var top by mutableStateOf<PageKey>(PageKey.Pushed(2))
        var app = Color.Unspecified
        var page = Color.Unspecified
        var bar = Color.Unspecified
        compose.setContent {
            SdatTheme(Accent.Blue, isDark = false) {
                app = SdatTheme.colors.sheet
                PageOverBar(top, bar = { bar = SdatTheme.colors.sheet }) {
                    // Composed all along, as a page is while it slides away.
                    CompositionLocalProvider(LocalPage provides album) {
                        SdatTheme(coverScheme(0xFF107060.toInt(), isDark = false), isDark = false) {
                            page = SdatTheme.colors.sheet
                            TintBar()
                        }
                    }
                }
            }
        }
        compose.waitForIdle()
        assertNotEquals(app, page)
        assertEquals(app, bar)
        top = album
        compose.waitForIdle()
        assertEquals(page, bar)
        top = PageKey.Pushed(2)
        compose.waitForIdle()
        assertEquals(app, bar)
    }
}
