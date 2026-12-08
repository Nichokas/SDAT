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
import com.materialkolor.quantize.QuantizerCelebi
import com.materialkolor.scheme.SchemeContent
import com.materialkolor.score.Score
import com.nichokas.sdat.core.Downloads
import com.nichokas.sdat.ui.kit.SdatTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * [content] in a Material scheme seeded from the cover at [url], light or dark like the app. It stays on the
 * app's scheme until the cover loads, and for a cover with no colour to seed with.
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

/** The colour Material would seed a theme with from these ARGB pixels; null when none is colourful enough. */
fun coverSeed(pixels: IntArray): Int? =
    Score.score(QuantizerCelebi.quantize(pixels, 128), desired = 1, fallbackColorArgb = null).firstOrNull()

/** Material's content scheme, which keeps the seed's own hue and chroma where the wallpaper's tonal spot mutes them. */
fun coverScheme(seed: Int, isDark: Boolean): ColorScheme {
    val s = SchemeContent(Hct.fromInt(seed), isDark, 0.0)
    return (if (isDark) darkColorScheme() else lightColorScheme()).copy(
        primary = Color(s.primary), onPrimary = Color(s.onPrimary),
        primaryContainer = Color(s.primaryContainer), onPrimaryContainer = Color(s.onPrimaryContainer),
        inversePrimary = Color(s.inversePrimary),
        secondary = Color(s.secondary), onSecondary = Color(s.onSecondary),
        secondaryContainer = Color(s.secondaryContainer), onSecondaryContainer = Color(s.onSecondaryContainer),
        tertiary = Color(s.tertiary), onTertiary = Color(s.onTertiary),
        tertiaryContainer = Color(s.tertiaryContainer), onTertiaryContainer = Color(s.onTertiaryContainer),
        background = Color(s.background), onBackground = Color(s.onBackground),
        surface = Color(s.surface), onSurface = Color(s.onSurface),
        surfaceVariant = Color(s.surfaceVariant), onSurfaceVariant = Color(s.onSurfaceVariant),
        surfaceTint = Color(s.surfaceTint),
        inverseSurface = Color(s.inverseSurface), inverseOnSurface = Color(s.inverseOnSurface),
        error = Color(s.error), onError = Color(s.onError),
        errorContainer = Color(s.errorContainer), onErrorContainer = Color(s.onErrorContainer),
        outline = Color(s.outline), outlineVariant = Color(s.outlineVariant), scrim = Color(s.scrim),
        surfaceBright = Color(s.surfaceBright), surfaceDim = Color(s.surfaceDim),
        surfaceContainerLowest = Color(s.surfaceContainerLowest), surfaceContainerLow = Color(s.surfaceContainerLow),
        surfaceContainer = Color(s.surfaceContainer), surfaceContainerHigh = Color(s.surfaceContainerHigh),
        surfaceContainerHighest = Color(s.surfaceContainerHighest),
    )
}

private object CoverSeeds {
    // Touched only on the main thread. A cover with no colour is kept as null, so it isn't decoded again.
    private val seeds = object : LinkedHashMap<String, Int?>(16, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, Int?>) = size > 64
    }

    fun cached(url: String): Int? = seeds[url]

    suspend fun load(context: Context, url: String): Int? {
        if (url in seeds) return seeds[url]
        val request = ImageRequest.Builder(context)
            .data(Downloads.coverFile(url) ?: CoverUrl.sized(url, 160))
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
        seeds[url] = seed
        return seed
    }
}
