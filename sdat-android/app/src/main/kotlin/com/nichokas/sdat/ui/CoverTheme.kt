package com.nichokas.sdat.ui

import android.content.Context
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import coil3.SingletonImageLoader
import coil3.request.ImageRequest
import coil3.request.SuccessResult
import coil3.request.allowHardware
import coil3.toBitmap
import com.materialkolor.hct.Hct
import com.materialkolor.palettes.TonalPalette
import com.materialkolor.quantize.QuantizerCelebi
import com.materialkolor.scheme.SchemeContent
import com.materialkolor.score.Score
import com.nichokas.sdat.core.Downloads
import com.nichokas.sdat.ui.kit.SdatTheme
import kotlin.math.atan2
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.sin
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * [content] in a Material scheme seeded from the cover at [url], light or dark like the app. It stays on the
 * app's scheme until the cover loads.
 */
@Composable
fun CoverTheme(url: String?, content: @Composable () -> Unit) {
    val context = LocalContext.current
    val isDark = SdatTheme.colors.isDark
    val appScheme = MaterialTheme.colorScheme
    // Not keyed on the url: the previous cover's seed stays while the next one loads, so a track change
    // eases from one theme to the next instead of flashing the app's.
    var seed by remember { mutableStateOf(url?.let(CoverSeeds::cached)) }
    LaunchedEffect(url) { seed = url?.let { CoverSeeds.load(context, it) } }
    val scheme = remember(seed, isDark, appScheme) { seed?.let { coverScheme(it, isDark) } ?: appScheme }
    SdatTheme(scheme, isDark, content)
}

/** The colour Material would seed a theme with from these ARGB pixels, or a muted one when none is colourful enough. */
fun coverSeed(pixels: IntArray): Int {
    val colors = QuantizerCelebi.quantize(pixels, 128)
    return Score.score(colors, desired = 1, fallbackColorArgb = null).firstOrNull() ?: mutedSeed(colors)
}

/** The mean hue of [colors] at a low chroma; plain grey for a black and white cover, whose stray tints cancel out. */
private fun mutedSeed(colors: Map<Int, Int>): Int {
    var x = 0.0
    var y = 0.0
    for ((argb, count) in colors) {
        val hct = Hct.fromInt(argb)
        val hue = Math.toRadians(hct.hue)
        x += cos(hue) * hct.chroma * count
        y += sin(hue) * hct.chroma * count
    }
    val chroma = hypot(x, y) / colors.values.sum()
    if (chroma < 2) return Hct.from(0.0, 0.0, 50.0).toInt()
    return Hct.from(Math.toDegrees(atan2(y, x)), chroma.coerceIn(10.0, 12.0), 50.0).toInt()
}

/**
 * Material's content scheme, which keeps the seed's own hue and chroma where the wallpaper's tonal spot mutes them,
 * on surfaces that take the cover's colour too: Material's own are almost grey.
 */
fun coverScheme(seed: Int, isDark: Boolean): ColorScheme {
    val hct = Hct.fromInt(seed)
    val s = SchemeContent(hct, isDark, 0.0)
    // A weak seed, as a nearly black cover gives, barely tints the ground and leaves it deeper. A pure grey measures 2.
    val strength = if (hct.chroma < 3) 0.0 else (hct.chroma / 24).coerceAtMost(1.0)
    val ground = TonalPalette.fromHueAndChroma(hct.hue, strength * hct.chroma.coerceAtMost(if (isDark) 36.0 else 20.0))
    fun tone(dark: Int, light: Int) = Color(ground.getHct(if (isDark) dark + 6 * strength else light.toDouble()).toInt())
    return (if (isDark) darkColorScheme() else lightColorScheme()).copy(
        // Material's light primary, tone 40, falls short of 4.5:1 on the fill.
        primary = if (isDark) Color(s.primary) else Color(s.primaryPalette.tone(33)), onPrimary = Color(s.onPrimary),
        primaryContainer = Color(s.primaryContainer), onPrimaryContainer = Color(s.onPrimaryContainer),
        inversePrimary = Color(s.inversePrimary),
        secondary = Color(s.secondary), onSecondary = Color(s.onSecondary),
        secondaryContainer = Color(s.secondaryContainer), onSecondaryContainer = Color(s.onSecondaryContainer),
        tertiary = Color(s.tertiary), onTertiary = Color(s.onTertiary),
        tertiaryContainer = Color(s.tertiaryContainer), onTertiaryContainer = Color(s.onTertiaryContainer),
        background = tone(12, 91), onBackground = Color(s.onBackground),
        surface = tone(12, 91), onSurface = Color(s.onSurface),
        surfaceVariant = Color(s.surfaceVariant), onSurfaceVariant = Color(s.onSurfaceVariant),
        surfaceTint = Color(s.surfaceTint),
        inverseSurface = Color(s.inverseSurface), inverseOnSurface = Color(s.inverseOnSurface),
        error = Color(s.error), onError = Color(s.onError),
        errorContainer = Color(s.errorContainer), onErrorContainer = Color(s.onErrorContainer),
        outline = Color(s.outline), outlineVariant = tone(28, 76), scrim = Color(s.scrim),
        surfaceBright = tone(24, 95), surfaceDim = tone(12, 82),
        surfaceContainerLowest = tone(7, 91), surfaceContainerLow = tone(12, 89),
        surfaceContainer = tone(15, 86), surfaceContainerHigh = tone(19, 84),
        surfaceContainerHighest = tone(23, 82),
    )
}

private object CoverSeeds {
    // Touched only on the main thread.
    private val seeds = object : LinkedHashMap<String, Int>(16, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, Int>) = size > 64
    }

    /** The player and an album's page name different sizes of one cover, which share its seed. */
    private fun thumbnail(url: String) = CoverUrl.sized(url, 160)

    fun cached(url: String): Int? = seeds[thumbnail(url)]

    suspend fun load(context: Context, url: String): Int? {
        cached(url)?.let { return it }
        val request = ImageRequest.Builder(context)
            .data(Downloads.coverFile(url) ?: thumbnail(url))
            .size(128)
            // Pixels are read on the CPU, which a hardware bitmap does not allow.
            .allowHardware(false)
            .build()
        // A failed load is not remembered, so the next showing tries again.
        val bitmap = (SingletonImageLoader.get(context).execute(request) as? SuccessResult)?.image?.toBitmap() ?: return null
        val seed = withContext(Dispatchers.Default) {
            val pixels = IntArray(bitmap.width * bitmap.height)
            bitmap.getPixels(pixels, 0, bitmap.width, 0, 0, bitmap.width, bitmap.height)
            coverSeed(pixels)
        }
        seeds[thumbnail(url)] = seed
        return seed
    }
}
