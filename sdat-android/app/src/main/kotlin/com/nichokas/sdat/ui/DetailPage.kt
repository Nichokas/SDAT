package com.nichokas.sdat.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.text.TextAutoSize
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.min
import androidx.compose.ui.unit.sp
import com.nichokas.sdat.core.Chrome
import com.nichokas.sdat.core.Fav
import com.nichokas.sdat.core.Favs
import com.nichokas.sdat.core.Live
import com.nichokas.sdat.core.Route
import com.nichokas.sdat.ui.kit.Button
import com.nichokas.sdat.ui.kit.ButtonSize
import com.nichokas.sdat.ui.kit.Emphasis
import com.nichokas.sdat.ui.kit.HeaderHeight
import com.nichokas.sdat.ui.kit.IconButton
import com.nichokas.sdat.ui.kit.MenuAction
import com.nichokas.sdat.ui.kit.PopupMenu
import com.nichokas.sdat.ui.kit.SdatTheme
import com.nichokas.sdat.ui.kit.SdatType
import com.nichokas.sdat.ui.kit.menuAnchor
import uniffi.tonearm_ffi.FavouriteKind
import uniffi.tonearm_ffi.Track

/** Error page body with a retry. */
@Composable
fun LoadFailed(message: String, onRetry: () -> Unit) {
    Column(
        Modifier.fillMaxWidth().padding(vertical = 80.dp, horizontal = 24.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        SdatIcon("wifi.exclamationmark", null, size = 40.dp, tint = SdatTheme.colors.secondaryContent)
        Text("Couldn't load", style = SdatType.title2, fontWeight = FontWeight.Bold)
        Text(message, style = SdatType.body, color = SdatTheme.colors.secondaryContent, textAlign = TextAlign.Center)
        Button(onRetry, Modifier.padding(top = 8.dp), size = ButtonSize.Medium) { Text("Retry") }
    }
}

/**
 * Album and playlist page: the cover running up under the status bar with the title over its fade, Play and Shuffle,
 * the tracks and a footer. While [reorder] is set, its rows replace the tracks and [onReordered] ends it. The whole
 * page takes the cover's colour, as the player does.
 */
@Composable
fun DetailPage(
    title: String,
    subtitle: String,
    subtitleRoute: Route?,
    cover: String?,
    coverVideo: String? = null,
    mosaic: List<String>,
    tracks: List<Track>,
    loadingMore: Boolean,
    footer: String,
    favourite: Pair<FavouriteKind, String>?,
    numbered: Boolean,
    ownPlaylistId: String?,
    onRemoved: (String) -> Unit,
    onRetry: (() -> Unit)? = null,
    paginationError: String? = null,
    onRetryMore: (() -> Unit)? = null,
    menu: List<MenuAction> = emptyList(),
    reorder: ReorderRows? = null,
    onReordered: () -> Unit = {},
    listState: LazyListState = rememberLazyListState(),
    sortButton: @Composable () -> Unit = {},
) = CoverTheme(cover) {
    TintBar()
    val player = LocalTrackPlayer.current
    val fav = favourite?.let { (kind, id) -> Fav(kind, id) }
    LaunchedEffect(fav) { fav?.let { Favs.check(it) } }
    val isFav = fav?.let(Favs::known) ?: false
    val toggleFav: () -> Unit = { fav?.let { Favs.set(it, !isFav) } }
    val reorderState = remember(listState) { ReorderState(listState) }
    val hero = remember { HeroTitle() }
    CoverPage(
        title = title,
        hero = hero,
        listState = listState,
        listModifier = if (reorder == null) Modifier else Modifier.reorder(reorderState, listOf(reorder), 0.dp, LocalLayoutDirection.current),
        overlay = { barHeight -> ReorderOverlay(reorderState, topInset = barHeight) { ReorderRowContent(it) } },
        actions = {
            if (reorder != null) {
                Button(onReordered, emphasis = Emphasis.Prominent, size = ButtonSize.Medium) { Text("Done") }
                return@CoverPage
            }
            sortButton()
            if (favourite != null) {
                IconButton(toggleFav) {
                    SdatIcon(if (isFav) "checkmark" else "plus", if (isFav) "Remove from Collection" else "Add to Collection", size = 20.dp)
                }
            }
            val items = buildList {
                // An empty list queues nothing, so it offers nothing to confirm.
                if (tracks.isNotEmpty()) {
                    add(MenuAction("Play Next", "text.line.first.and.arrowtriangle.forward", onClick = {
                        if (!Live.userPlayNext(tracks)) { player.playNext(tracks); Chrome.flash("Playing next") }
                    }))
                    add(MenuAction("Add to Queue", "text.line.last.and.arrowtriangle.forward", onClick = {
                        if (!Live.userEnqueue(tracks)) { player.addToQueue(tracks); Chrome.flash("Added to queue") }
                    }))
                    addAll(downloadMenuItems(tracks))
                }
                if (favourite != null) {
                    add(MenuAction(if (isFav) "Remove from Collection" else "Add to Collection", if (isFav) "star.slash" else "star", separatorBefore = isNotEmpty(), onClick = toggleFav))
                }
                menu.forEachIndexed { i, action -> add(if (i == 0) action.copy(separatorBefore = isNotEmpty()) else action) }
            }
            if (items.isNotEmpty()) DetailMenu(title, items)
        },
    ) {
        item(key = "header") {
            Column(Modifier.fillMaxWidth().padding(bottom = 8.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                Hero(title, subtitle, subtitleRoute, cover, coverVideo, mosaic, hero)
                PlayShuffleButtons(
                    play = { player.playInOrder(tracks, title) },
                    shuffle = { player.playShuffled(tracks, title) },
                    enabled = tracks.isNotEmpty(),
                    modifier = Modifier.padding(horizontal = ListGutter, vertical = 8.dp),
                )
                if (paginationError != null && onRetryMore != null) {
                    Text("Couldn't load all tracks", style = SdatType.body, modifier = Modifier.padding(top = 16.dp))
                    Text(paginationError, Modifier.padding(horizontal = ListGutter), style = SdatType.footnote, color = SdatTheme.colors.secondaryContent, textAlign = TextAlign.Center)
                    Button(onRetryMore, Modifier.padding(top = 8.dp), size = ButtonSize.Medium) { Text("Retry") }
                }
            }
        }
        if (reorder != null) reorderItems(reorder, reorderState)
        else trackItems(tracks, source = title, showCover = !numbered, numbered = numbered, ownPlaylistId = ownPlaylistId, onRemoved = onRemoved)
        if (loadingMore) {
            item(key = "loading") {
                Box(Modifier.fillMaxWidth().padding(vertical = 12.dp), contentAlignment = Alignment.Center) {
                    CircularProgressIndicator(Modifier.size(24.dp), color = SdatTheme.colors.secondaryContent, strokeWidth = 2.dp)
                }
            }
        }
        item(key = "footer") {
            Text(footer, style = SdatType.footnote, color = SdatTheme.colors.secondaryContent, modifier = Modifier.padding(start = ListGutter, top = 8.dp, end = ListGutter))
        }
        if (onRetry != null) {
            item(key = "retry") {
                Button(onRetry, Modifier.padding(start = ListGutter, top = 12.dp), size = ButtonSize.Medium) { Text("Retry") }
            }
        }
    }
}

/** Where the big title is in the page's first item, in pixels from the item's top. */
private class HeroTitle {
    /** Starts at the item's top. */
    var hero: LayoutCoordinates? = null
    var top by mutableFloatStateOf(Float.POSITIVE_INFINITY)
        private set
    var bottom by mutableFloatStateOf(Float.POSITIVE_INFINITY)
        private set

    fun titleAt(at: LayoutCoordinates) {
        top = (hero ?: return).localPositionOf(at).y
        bottom = top + at.size.height
    }
}

private fun LazyListState.isPast(y: Float) = firstVisibleItemIndex > 0 || firstVisibleItemScrollOffset > y

/**
 * A list whose first item runs up under the status bar. The bar over it only has its buttons until the [hero] title
 * comes up to it; then it fills in, and takes the title once that one is gone. The scroll is read while drawing.
 */
@Composable
private fun CoverPage(
    title: String,
    hero: HeroTitle,
    listState: LazyListState,
    listModifier: Modifier,
    actions: @Composable RowScope.() -> Unit,
    overlay: @Composable (barHeight: Dp) -> Unit,
    content: LazyListScope.() -> Unit,
) {
    val colors = SdatTheme.colors
    val barHeight = coverBarHeight()
    val barPx = with(LocalDensity.current) { barHeight.toPx() }
    val titleGone by remember(listState, hero, barPx) { derivedStateOf { listState.isPast(hero.bottom - barPx) } }
    Box(Modifier.fillMaxSize().background(colors.sheet)) {
        LazyColumn(Modifier.fillMaxSize().then(listModifier), state = listState, contentPadding = PaddingValues(bottom = BarFade), content = content)
        overlay(barHeight)
        CoverBar(
            // The filled bar covers rows, which must not take its taps.
            Modifier.then(if (titleGone) Modifier.pointerInput(Unit) { detectTapGestures {} } else Modifier).drawBehind {
                val fade = 40.dp.toPx()
                val filled = if (listState.firstVisibleItemIndex > 0) 1f else ((listState.firstVisibleItemScrollOffset - hero.top + size.height + fade) / fade).coerceIn(0f, 1f)
                // Keeps the status bar's icons readable over any cover.
                drawRect(easedFade(colors.sheet, from = 0.7f, to = 0f, endY = size.height))
                drawRect(colors.frame, alpha = filled)
            },
        ) {
            Box(Modifier.weight(1f).padding(start = 4.dp)) { BarTitle(title, titleGone) }
            actions()
        }
    }
}

@Composable
private fun BarTitle(title: String, shown: Boolean) = AnimatedVisibility(shown, enter = fadeIn(), exit = fadeOut()) {
    Text(title, style = SdatType.headline.copy(fontSize = 16.sp, fontWeight = FontWeight.Medium), maxLines = 1, overflow = TextOverflow.Ellipsis)
}

@Composable
private fun coverBarHeight() = WindowInsets.statusBars.asPaddingValues().calculateTopPadding() + HeaderHeight

@Composable
private fun CoverBar(modifier: Modifier = Modifier, content: @Composable RowScope.() -> Unit) {
    Row(
        modifier.fillMaxWidth().statusBarsPadding().height(HeaderHeight).padding(horizontal = 16.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        IconButton(Chrome::pop) { SdatIcon("arrow.left", "Back", size = 22.dp) }
        content()
    }
}

/** How tall the cover is: all of its square on a phone, less where that would push the tracks off the screen. */
@Composable
private fun heroHeight(width: Dp): Dp = min(width, LocalWindowInfo.current.containerDpSize.height * 0.55f)

/** A vertical fade without the visible bands a straight one has where it starts and ends. */
internal fun easedFade(color: Color, from: Float, to: Float, endY: Float) = Brush.verticalGradient(
    List(9) {
        val t = it / 8f
        color.copy(alpha = from + (to - from) * t * t * (3 - 2 * t))
    },
    endY = endY,
)

private val FadeHeight = 128.dp

/** Under the big title: [FadeHeight] of fade, then nearly the page's colour, so the text reads over any cover. */
private fun Modifier.heroFade(sheet: Color) = drawBehind {
    val fade = FadeHeight.toPx()
    drawRect(easedFade(sheet, from = 0f, to = 0.88f, endY = fade), size = size.copy(height = fade))
    drawRect(Brush.verticalGradient(listOf(sheet.copy(alpha = 0.88f), sheet), startY = fade), Offset(0f, fade), size.copy(height = size.height - fade))
}.padding(top = FadeHeight)

/** The page while its album or playlist loads. */
@Composable
internal fun DetailLoading() {
    val sheet = SdatTheme.colors.sheet
    Box(Modifier.fillMaxSize().background(sheet)) {
        BoxWithConstraints(Modifier.clipToBounds()) {
            val height = heroHeight(maxWidth)
            Column(Modifier.wrapContentHeight(Alignment.Top, unbounded = true)) {
                Box(contentAlignment = Alignment.BottomStart) {
                    Skeleton(height = height, radius = 0.dp)
                    Column(Modifier.fillMaxWidth().heroFade(sheet).padding(horizontal = ListGutter, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                        Skeleton(width = 240.dp, height = 28.dp)
                        Skeleton(width = 130.dp, height = 14.dp)
                    }
                }
                Column(Modifier.padding(horizontal = ListGutter, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(14.dp)) {
                    Row(Modifier.padding(bottom = 6.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        repeat(2) { Skeleton(Modifier.weight(1f), height = 50.dp, radius = 25.dp) }
                    }
                    repeat(8) { RowSkeleton() }
                }
            }
        }
        CoverBar {}
    }
}

/** The cover from edge to edge, fading into the page under its title. Without a cover, a small placeholder. */
@Composable
private fun Hero(title: String, subtitle: String, subtitleRoute: Route?, cover: String?, video: String?, mosaic: List<String>, at: HeroTitle) {
    BoxWithConstraints(Modifier.fillMaxWidth().onPlaced { at.hero = it }) {
        if (cover == null && mosaic.size != 4) {
            Column(Modifier.padding(start = ListGutter, top = coverBarHeight() + 8.dp, end = ListGutter)) {
                Cover(null, 160.dp, Modifier.padding(bottom = 16.dp), radius = 24.dp)
                HeroText(title, subtitle, subtitleRoute, at)
            }
            return@BoxWithConstraints
        }
        val width = maxWidth
        val height = heroHeight(width)
        Box(Modifier.heightIn(min = height), contentAlignment = Alignment.BottomStart) {
            Box(Modifier.align(Alignment.TopCenter).size(width, height).clipToBounds(), contentAlignment = Alignment.Center) {
                Artwork(cover, video, mosaic, width)
            }
            Column(Modifier.fillMaxWidth().heroFade(SdatTheme.colors.sheet).padding(horizontal = ListGutter)) {
                HeroText(title, subtitle, subtitleRoute, at)
            }
        }
    }
}

@Composable
private fun HeroText(title: String, subtitle: String, subtitleRoute: Route?, at: HeroTitle) {
    Text(
        title,
        Modifier.semantics { heading() }.onPlaced(at::titleAt),
        style = SdatType.largeTitle.copy(lineHeight = 1.15.em, letterSpacing = (-0.4).sp),
        autoSize = TextAutoSize.StepBased(minFontSize = 22.sp, maxFontSize = 32.sp, stepSize = 2.sp),
        maxLines = 3,
        overflow = TextOverflow.Ellipsis,
    )
    Text(
        subtitle,
        (if (subtitleRoute == null) Modifier else Modifier.clickable(role = Role.Button) { Chrome.push(subtitleRoute) }).padding(vertical = 8.dp),
        style = SdatType.body.copy(fontSize = 16.sp, fontWeight = FontWeight.Medium),
        color = if (subtitleRoute == null) SdatTheme.colors.secondaryContent else SdatTheme.colors.accent,
    )
}

/** The cover, or a 2x2 grid when the playlist has four distinct album covers. */
@Composable
private fun Artwork(cover: String?, video: String?, mosaic: List<String>, side: Dp) {
    val unbounded = Modifier.wrapContentHeight(unbounded = true)
    if (mosaic.size != 4) return Cover(cover, side, unbounded, radius = 0.dp, video = video)
    Column(unbounded) {
        mosaic.chunked(2).forEach { row -> Row { row.forEach { Cover(it, side / 2, radius = 0.dp) } } }
    }
}

/** A button of the top bar, the ellipsis by default, and the menu it opens. */
@Composable
fun DetailMenu(title: String, items: List<MenuAction>, symbol: String = "ellipsis", label: String = "More") {
    var bounds by remember { mutableStateOf<Rect?>(null) }
    var open by remember { mutableStateOf(false) }
    IconButton({ open = true }, Modifier.onGloballyPositioned { bounds = it.boundsInRoot() }.menuAnchor(open)) {
        SdatIcon(symbol, label, size = 20.dp)
    }
    if (open) {
        PopupMenu(
            anchorBounds = bounds,
            actions = items,
            title = title,
            onDismiss = { open = false },
        )
    }
}
