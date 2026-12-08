package com.nichokas.sdat.ui

import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.graphics.toArgb
import com.materialkolor.hct.Hct
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import kotlin.math.abs

class CoverThemeTest {
    private val teal = 0xFF64C3A8.toInt()
    private val peach = 0xFFF2A972.toInt()
    private val coral = 0xFFD46550.toInt()

    private fun pixels(vararg parts: Pair<Int, Int>) = parts.flatMap { (argb, n) -> List(n) { argb } }.toIntArray()

    private fun hueDistance(a: Int, b: Int): Double {
        val d = abs(Hct.fromInt(a).hue - Hct.fromInt(b).hue) % 360
        return minOf(d, 360 - d)
    }

    @Test
    fun seedsFromTheCoversMainColourWithoutMixingItsHues() {
        val seed = coverSeed(pixels(teal to 600, peach to 300, coral to 100))
        assertNotNull(seed)
        assertTrue("seed should be teal", hueDistance(seed!!, teal) < 15)
    }

    @Test
    fun aCoverWithoutColourGivesNoSeed() {
        assertNull(coverSeed(pixels(0xFF000000.toInt() to 400, 0xFFFFFFFF.toInt() to 400, 0xFF808080.toInt() to 200)))
    }

    @Test
    fun theSchemeKeepsTheSeedsHueAndFollowsTheMode() {
        val dark = coverScheme(teal, isDark = true)
        val light = coverScheme(teal, isDark = false)
        assertTrue(hueDistance(dark.primary.toArgb(), teal) < 15)
        assertTrue(dark.surface.luminance() < 0.1f)
        assertTrue(light.surface.luminance() > 0.8f)
        assertTrue(dark.onSurface.luminance() > 0.5f)
    }
}
