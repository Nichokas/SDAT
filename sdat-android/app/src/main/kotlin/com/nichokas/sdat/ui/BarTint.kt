package com.nichokas.sdat.ui

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.unit.dp
import com.nichokas.sdat.core.PageKey
import com.nichokas.sdat.ui.kit.SdatTheme
import com.nichokas.sdat.ui.kit.palette

/** How far above the bottom bar a page starts to turn into it. A list ends with this much room, so its last row stays clear. */
internal val BarFade = 48.dp

private val LocalBarTints = staticCompositionLocalOf<MutableMap<PageKey, ColorScheme>?> { null }

/** Gives the bottom bar the colours of this page's theme while the page is on top. */
@Composable
internal fun TintBar() {
    val tints = LocalBarTints.current ?: return
    val page = LocalPage.current
    val scheme = MaterialTheme.colorScheme
    DisposableEffect(tints, page, scheme) {
        tints[page] = scheme
        onDispose { tints.remove(page) }
    }
}

/**
 * [page] over [bar], fading into it. The bar takes the colours of the page on [top] if that one asks with [TintBar],
 * and eases back to the app's as soon as another page comes.
 */
@Composable
internal fun PageOverBar(top: PageKey, fades: Boolean = true, bar: @Composable () -> Unit, page: @Composable () -> Unit) {
    val tints = remember { mutableStateMapOf<PageKey, ColorScheme>() }
    val scheme = tints[top] ?: MaterialTheme.colorScheme
    val isDark = SdatTheme.colors.isDark
    // As long as the theme takes to ease, so the fade keeps the bar's colour.
    val sheet by animateColorAsState(remember(scheme, isDark) { scheme.palette(isDark).sheet }, tween(500), label = "bar")
    Column(Modifier.fillMaxSize()) {
        Box(Modifier.weight(1f).then(if (fades) Modifier.fadeInto { sheet } else Modifier)) {
            CompositionLocalProvider(LocalBarTints provides tints, content = page)
        }
        SdatTheme(scheme, isDark, bar)
    }
}

private fun Modifier.fadeInto(color: () -> Color) = drawWithCache {
    val height = BarFade.toPx()
    val fade = easedFade(color(), from = 0f, to = 1f, endY = height)
    onDrawWithContent {
        drawContent()
        translate(top = size.height - height) { drawRect(fade, size = size.copy(height = height)) }
    }
}
