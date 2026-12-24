package com.nichokas.sdat.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nichokas.sdat.core.ArtistCache
import com.nichokas.sdat.core.Chrome
import com.nichokas.sdat.core.PagedLoader
import com.nichokas.sdat.core.Route
import com.nichokas.sdat.core.Sort
import com.nichokas.sdat.core.SortChoice
import com.nichokas.sdat.core.artistLine
import com.nichokas.sdat.core.genreChips
import com.nichokas.sdat.core.year
import com.nichokas.sdat.ui.kit.Button
import com.nichokas.sdat.ui.kit.ButtonSize
import com.nichokas.sdat.ui.kit.Emphasis
import com.nichokas.sdat.ui.kit.MenuAction
import com.nichokas.sdat.ui.kit.SdatTheme
import com.nichokas.sdat.ui.kit.SdatType
import uniffi.tonearm_ffi.Album
import uniffi.tonearm_ffi.ArtistRef
import uniffi.tonearm_ffi.GenreCount
import uniffi.tonearm_ffi.Playlist
import uniffi.tonearm_ffi.Track

/** Side margin of browse lists, as iOS plain lists. Lists run edge to edge and each row keeps this margin. */
val ListGutter = 16.dp

@Composable
private fun RouteRow(route: Route, onOpen: () -> Unit = {}, content: @Composable () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clickable(role = Role.Button) { onOpen(); Chrome.push(route) }
            .padding(horizontal = ListGutter, vertical = 6.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.weight(1f)) { content() }
        SdatIcon("chevron.right", null, size = 14.dp, tint = SdatTheme.colors.tertiaryContent)
    }
}

/** A line under a row's text, which starts [inset] into the gutter: past a 44 dp cover unless the row has another. */
@Composable
internal fun BrowseRowDivider(inset: Dp = 56.dp) {
    HorizontalDivider(Modifier.padding(start = ListGutter + inset, end = ListGutter), color = SdatTheme.colors.separator)
}

@Composable
fun AlbumRow(album: Album) = RouteRow(Route.Album(album.id)) { MediaRow(album.title, album.artistLine, album.coverUrl) }

/** The artist page opens with the row's name and picture while it loads the rest. */
@Composable
fun ArtistRow(artist: ArtistRef, subtitle: String = "") =
    RouteRow(Route.Artist(artist.id), onOpen = { ArtistCache.hint(artist.id, artist.name, artist.pictureUrl) }) {
        MediaRow(artist.name, subtitle, artist.pictureUrl, round = true)
    }

@Composable
fun PlaylistRow(playlist: Playlist) =
    RouteRow(Route.Playlist(playlist.id)) { MediaRow(playlist.title, playlist.creator.orEmpty(), playlist.coverUrl) }

@Composable
fun SectionHeader(
    title: String,
    modifier: Modifier = Modifier,
    style: TextStyle = SdatType.title3,
    trailing: @Composable () -> Unit = {},
) {
    Row(modifier.fillMaxWidth().padding(horizontal = ListGutter), verticalAlignment = Alignment.CenterVertically) {
        Text(title, style = style, fontWeight = FontWeight.Bold, modifier = Modifier.weight(1f))
        trailing()
    }
}

/** One card of a horizontal shelf. */
data class ShelfItem(val key: String, val title: String, val subtitle: String, val cover: String?, val route: Route, val round: Boolean = false)

fun Album.shelfItem(subtitle: String = artistLine) = ShelfItem(id, title, subtitle, coverUrl, Route.Album(id))
fun Playlist.shelfItem() = ShelfItem(id, title, creator.orEmpty(), coverUrl, Route.Playlist(id))
fun ArtistRef.shelfItem() = ShelfItem(id, name, "", pictureUrl, Route.Artist(id), round = true)

/** Horizontal carousel of 140 dp covers that push their page. */
@Composable
fun MediaShelf(items: List<ShelfItem>, modifier: Modifier = Modifier) {
    LazyRow(
        modifier.fillMaxWidth(),
        contentPadding = PaddingValues(horizontal = ListGutter),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        // Explore sections can repeat an item, and a repeated key crashes the row.
        itemsIndexed(items, key = { i, it -> "${it.key}#$i" }) { _, item ->
            Column(
                Modifier.width(140.dp).clickable(role = Role.Button) { Chrome.push(item.route) },
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Cover(item.cover, 140.dp, radius = 10.dp, circle = item.round)
                Text(item.title, style = SdatType.subheadline, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (item.subtitle.isNotEmpty()) {
                    Text(item.subtitle, style = SdatType.caption1, color = SdatTheme.colors.secondaryContent, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
        }
    }
}

/** An artist's albums, each under its year. */
@Composable
fun AlbumShelf(albums: List<Album>, modifier: Modifier = Modifier) =
    MediaShelf(albums.map { it.shelfItem(subtitle = year(it.releaseDate) ?: it.artistLine) }, modifier)

/** Play and Shuffle side by side; [compact] is the small pair under an artist's Top Tracks. */
@Composable
fun PlayShuffleButtons(play: () -> Unit, shuffle: () -> Unit, modifier: Modifier = Modifier, enabled: Boolean = true, compact: Boolean = false) {
    val size = if (compact) ButtonSize.Small else ButtonSize.Large
    val style = if (compact) SdatType.subheadline.copy(fontWeight = FontWeight.SemiBold) else SdatType.headline
    Row(modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Button(play, Modifier.weight(1f), enabled = enabled, emphasis = Emphasis.Prominent, size = size) {
            SdatIcon("play.fill", null, size = if (compact) 16.dp else 20.dp)
            Text("Play", style = style, modifier = Modifier.padding(start = 6.dp))
        }
        Button(shuffle, Modifier.weight(1f), enabled = enabled, size = size) {
            SdatIcon("shuffle", null, size = if (compact) 16.dp else 20.dp, tint = SdatTheme.colors.content)
            Text("Shuffle", style = style, color = SdatTheme.colors.content, modifier = Modifier.padding(start = 6.dp))
        }
    }
}

/** iOS ContentUnavailableView: a symbol, a title and a hint, centred. */
@Composable
fun Unavailable(symbol: String, title: String, message: String? = null) {
    Column(
        Modifier.fillMaxWidth().padding(horizontal = 32.dp, vertical = 48.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        SdatIcon(symbol, null, size = 44.dp, tint = SdatTheme.colors.secondaryContent)
        Text(title, style = SdatType.title2, fontWeight = FontWeight.Bold, textAlign = TextAlign.Center)
        if (message != null) Text(message, style = SdatType.body, color = SdatTheme.colors.secondaryContent, textAlign = TextAlign.Center)
    }
}

/** A track row inside the browse gutter; tapping it plays all of [tracks] from it. */
@Composable
fun TrackItem(
    tracks: List<Track>,
    index: Int,
    source: String?,
    showCover: Boolean = true,
    numbered: Boolean = false,
    ownPlaylistId: String? = null,
    onRemoved: ((String) -> Unit)? = null,
) {
    val player = LocalTrackPlayer.current
    val t = tracks[index]
    TrackMenuRow(t, onClick = { player.play(tracks, index, source) }, ownPlaylistId = ownPlaylistId, onRemoved = onRemoved) {
        TrackRow(t, Modifier.padding(horizontal = ListGutter, vertical = 6.dp), showCover = showCover, number = if (numbered) index + 1 else null)
    }
}

/**
 * The first [limit] of [tracks] as [TrackItem]s. [keyPrefix] keeps sections apart.
 * Playlist item IDs retain the row's menu state when another occurrence is removed.
 */
fun LazyListScope.trackItems(
    tracks: List<Track>,
    source: String?,
    keyPrefix: String = "track",
    limit: Int = tracks.size,
    showCover: Boolean = true,
    numbered: Boolean = false,
    ownPlaylistId: String? = null,
    onRemoved: ((String) -> Unit)? = null,
) {
    itemsIndexed(tracks.take(limit), key = { i, t -> trackKey(keyPrefix, i, t, ownPlaylistId != null) }) { i, _ ->
        if (i > 0) BrowseRowDivider(if (numbered) 36.dp else 56.dp)
        TrackItem(tracks, i, source, showCover, numbered, ownPlaylistId, onRemoved)
    }
}

private fun trackKey(prefix: String, i: Int, track: Track, inOwnPlaylist: Boolean): String {
    val itemId = if (inOwnPlaylist) track.playlistItemId else null
    return if (itemId != null) "$prefix:item:$itemId" else "$prefix:${track.id}#$i"
}

/** The rows of [trackItems] as it lists one of the user's playlists, for [reorderItems] to put in their place. */
@Composable
internal fun rememberPlaylistRows(tracks: List<Track>, onMove: (from: Int, to: Int) -> Boolean): ReorderRows {
    val move by rememberUpdatedState(onMove)
    return remember(tracks) {
        val keys = tracks.mapIndexed { i, t -> trackKey("track", i, t, inOwnPlaylist = true) }
        ReorderRows(tracks, keys, movable = { it.playlistItemId != null }) { from, to -> move(from, to) }
    }
}

/** A playlist's songs with drag handles. */
internal fun LazyListScope.reorderItems(rows: ReorderRows, state: ReorderState) {
    itemsIndexed(rows.tracks, key = { i, _ -> rows.keys[i] }) { i, t ->
        Row(
            Modifier.reorderRow(state, rows, i).fillMaxWidth()
                .semantics(mergeDescendants = true) { customActions = rows.accessibilityActions(i) },
            verticalAlignment = Alignment.CenterVertically,
        ) { ReorderRowContent(t, rows.canMove(i)) }
    }
}

@Composable
internal fun RowScope.ReorderRowContent(track: Track, movable: Boolean = true) {
    TrackRow(track, Modifier.weight(1f).padding(start = ListGutter, top = 6.dp, bottom = 6.dp))
    if (movable) ReorderHandle() else Spacer(Modifier.width(ReorderHandleWidth))
}

/**
 * The iOS infinite list: rows, then a spinner that loads the next page, an error with Retry, or the empty state.
 * [key] must stay unique across the list's items. [rows] can have others on top of the loaded ones and leave some out.
 */
fun <T> LazyListScope.paged(
    loader: PagedLoader<*>,
    rows: List<T>,
    key: (T) -> Any,
    row: @Composable (items: List<T>, index: Int) -> Unit,
) {
    val list = loader.list
    itemsIndexed(rows, key = { i, t -> "${key(t)}#$i" }) { i, _ ->
        LaunchedEffect(i, list.items.size, rows.size) { if (list.wantsMore(i + list.items.size - rows.size)) loader.more() }
        if (i > 0) BrowseRowDivider()
        row(rows, i)
    }
    val error = list.error
    when {
        error != null -> item(key = "paged-error") {
            Column(Modifier.padding(horizontal = ListGutter, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                ErrorBanner(error)
                Chip("Retry") { loader.retry() }
            }
        }
        !list.done -> item(key = "paged-more") {
            // A new search replaces the loader while this row stays composed, and a page can have no row to show.
            LaunchedEffect(loader, list.items.size.takeIf { rows.isEmpty() }) { loader.more() }
            Box(Modifier.fillMaxWidth().padding(16.dp), contentAlignment = Alignment.Center) {
                CircularProgressIndicator(Modifier.width(24.dp), color = SdatTheme.colors.secondaryContent, strokeWidth = 2.dp)
            }
        }
        rows.isEmpty() -> item(key = "paged-empty") { Unavailable("tray", "Nothing here yet") }
    }
}

/** iOS PagedTracks: Play and Shuffle over the [tracks] loaded so far, then the paged rows. */
fun LazyListScope.pagedTracks(loader: PagedLoader<*>, tracks: List<Track>, source: String) {
    if (tracks.isNotEmpty()) {
        item(key = "paged-play") {
            val player = LocalTrackPlayer.current
            PlayShuffleButtons(
                play = { player.playInOrder(tracks, source) },
                shuffle = { player.playShuffled(tracks, source) },
                modifier = Modifier.padding(horizontal = ListGutter, vertical = 8.dp),
            )
        }
    }
    paged(loader, tracks, { it.id }) { items, i -> TrackItem(items, i, source) }
}

/** Shows one of [genres]; tapping the [chosen] one again shows them all. Takes no room without genres. */
@Composable
fun GenreChips(genres: List<GenreCount>, chosen: GenreCount?, onChoose: (GenreCount?) -> Unit) {
    val list = rememberLazyListState()
    val chips = genreChips(genres, chosen)
    if (chips.isEmpty()) return
    LazyRow(
        Modifier.fillMaxWidth(),
        state = list,
        contentPadding = PaddingValues(horizontal = ListGutter, vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        items(chips, key = { it.id }) { genre ->
            val on = genre.id == chosen?.id
            Chip(genre.name, selected = on) {
                onChoose(genre.takeUnless { on })
                // It moves to the front.
                list.requestScrollToItem(0)
            }
        }
    }
}

/** A menu of [choices] to sort a list by, after [first]. */
@Composable
fun <K> SortButton(choices: List<SortChoice<K>>, sort: Sort<K>?, first: List<MenuAction> = emptyList(), onSort: (Sort<K>) -> Unit) {
    val rows = choices.map { choice ->
        val current = sort?.takeIf { it.by == choice.by }
        MenuAction(
            choice.label,
            "checkmark".takeIf { current != null },
            subtitle = current?.let { choice.values.label(it.direction) },
            onClick = { onSort(choice.picked(sort)) },
        )
    }
    DetailMenu("Sort by", first + rows, symbol = "arrow.up.arrow.down", label = "Sort")
}
