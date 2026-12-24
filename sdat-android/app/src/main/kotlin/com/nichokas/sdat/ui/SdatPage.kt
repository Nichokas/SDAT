package com.nichokas.sdat.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.pulltorefresh.PullToRefreshDefaults
import androidx.compose.material3.pulltorefresh.pullToRefresh
import androidx.compose.material3.pulltorefresh.rememberPullToRefreshState
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nichokas.sdat.ui.kit.SdatTheme
import com.nichokas.sdat.ui.kit.SheetPage

/** How far above the bottom bar a page starts to turn into it. A list ends with this much room, so its last row stays clear. */
internal val BarFade = 48.dp

/** Turns the bottom of the page into [bar], the colour of the bar under it: a page tinted by its cover would end in a hard line. */
internal fun Modifier.fadeIntoBar(bar: Color) = drawWithCache {
    val height = BarFade.toPx()
    val fade = easedFade(bar, from = 0f, to = 1f, endY = height)
    onDrawWithContent {
        drawContent()
        translate(top = size.height - height) { drawRect(fade, size = size.copy(height = height)) }
    }
}

/**
 * A list on the page's sheet. [onBack] shows a back button; pass `Chrome::pop` on pushed pages.
 * [pinnedContent] stays above the list while it scrolls; [onRefresh] turns on pull to refresh. [overlay] goes over
 * the list, from its top. [topPadding] is above the first row, 0 for a picture that reaches the sheet's edge.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SdatPage(
    title: String,
    modifier: Modifier = Modifier,
    listState: LazyListState = rememberLazyListState(),
    onBack: (() -> Unit)? = null,
    actions: @Composable RowScope.() -> Unit = {},
    pinnedContent: (@Composable () -> Unit)? = null,
    isRefreshing: Boolean = false,
    onRefresh: (() -> Unit)? = null,
    listModifier: Modifier = Modifier,
    topPadding: Dp = 8.dp,
    overlay: (@Composable () -> Unit)? = null,
    content: LazyListScope.() -> Unit,
) {
    SheetPage(title, onBack, modifier, actions) {
        val refreshState = onRefresh?.let { rememberPullToRefreshState() }
        val refresh = if (refreshState != null && onRefresh != null) {
            Modifier.pullToRefresh(isRefreshing = isRefreshing, state = refreshState, onRefresh = onRefresh)
        } else {
            Modifier
        }
        Box(Modifier.fillMaxSize().then(refresh)) {
            Column(Modifier.fillMaxSize()) {
                pinnedContent?.invoke()
                Box(Modifier.weight(1f).fillMaxWidth()) {
                    LazyColumn(
                        Modifier.fillMaxSize().then(listModifier),
                        state = listState,
                        contentPadding = PaddingValues(top = topPadding, bottom = BarFade),
                        content = content,
                    )
                    overlay?.invoke()
                }
            }
            if (refreshState != null) {
                PullToRefreshDefaults.Indicator(
                    state = refreshState,
                    isRefreshing = isRefreshing,
                    modifier = Modifier.align(Alignment.TopCenter),
                    containerColor = SdatTheme.colors.elevatedBackground,
                    color = SdatTheme.colors.accent,
                )
            }
        }
    }
}
