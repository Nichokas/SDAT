package com.nichokas.sdat.ui

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.graphics.toArgb
import com.materialkolor.hct.Hct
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

    private fun contrast(a: Color, b: Color): Float {
        val (dark, light) = listOf(a.luminance(), b.luminance()).sorted()
        return (light + 0.05f) / (dark + 0.05f)
    }

    @Test
    fun seedsFromTheCoversMainColourWithoutMixingItsHues() {
        val seed = coverSeed(pixels(teal to 600, peach to 300, coral to 100))
        assertTrue("seed should be teal", hueDistance(seed, teal) < 15)
    }

    @Test
    fun aBlackAndWhiteCoverStaysNeutral() {
        val seed = coverSeed(pixels(0xFF000000.toInt() to 400, 0xFFFFFFFF.toInt() to 400, 0xFF808080.toInt() to 200))
        assertTrue(Hct.fromInt(coverScheme(seed, isDark = true).surface.toArgb()).chroma < 3)
    }

    @Test
    fun aNearlyBlackCoverKeepsAHintOfItsOwnHue() {
        val navy = 0xFF0A0B10.toInt()
        val seed = coverSeed(pixels(navy to 950, 0xFF1A2030.toInt() to 50))
        val surface = coverScheme(seed, isDark = true).surface.toArgb()
        assertTrue(hueDistance(surface, navy) < 40)
        assertTrue(Hct.fromInt(surface).chroma in 3.0..12.0)
    }

    @Test
    fun theSchemeKeepsTheSeedsHueAndFollowsTheMode() {
        val dark = coverScheme(teal, isDark = true)
        val light = coverScheme(teal, isDark = false)
        assertTrue(hueDistance(dark.primary.toArgb(), teal) < 15)
        assertTrue(dark.surface.luminance() < 0.1f)
        assertTrue(light.surface.luminance() > 0.7f)
        assertTrue(dark.onSurface.luminance() > 0.5f)
    }

    @Test
    fun surfacesTakeTheCoversColour() {
        for (dark in listOf(true, false)) {
            val surface = Hct.fromInt(coverScheme(teal, dark).surface.toArgb())
            assertTrue("chroma ${surface.chroma}", surface.chroma > 15)
        }
    }

    @Test
    fun textReadsOnEverySurfaceOfEveryCover() {
        val hues = (0 until 360 step 30).flatMap { hue -> listOf(6.0, 40.0, 90.0).map { Hct.from(hue.toDouble(), it, 50.0).toInt() } }
        for (seed in hues) for (dark in listOf(true, false)) {
            val s = coverScheme(seed, dark)
            for (ground in listOf(s.surfaceContainerLowest, s.surfaceContainerLow, s.surfaceContainer, s.surfaceContainerHigh, s.surfaceContainerHighest)) {
                for (text in listOf(s.onSurface, s.onSurfaceVariant, s.primary)) {
                    assertTrue("seed ${Integer.toHexString(seed)} dark $dark: ${contrast(text, ground)}", contrast(text, ground) >= 4.5f)
                }
            }
        }
    }
}
