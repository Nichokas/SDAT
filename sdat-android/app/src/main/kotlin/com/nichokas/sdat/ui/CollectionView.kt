package com.nichokas.sdat.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nichokas.sdat.core.Chrome
import com.nichokas.sdat.core.CollectionSorting
import com.nichokas.sdat.core.Downloads
import com.nichokas.sdat.core.FavouriteSongs
import com.nichokas.sdat.core.Favs
import com.nichokas.sdat.core.Live
import com.nichokas.sdat.core.LocalRecent
import com.nichokas.sdat.core.OwnPlaylists
import com.nichokas.sdat.core.PagedLoader
import com.nichokas.sdat.core.PlaylistChanges
import com.nichokas.sdat.core.Preferences
import com.nichokas.sdat.core.Recents
import com.nichokas.sdat.core.Route
import com.nichokas.sdat.core.albumSorting
import com.nichokas.sdat.core.artistSorting
import com.nichokas.sdat.core.friendlyMessage
import com.nichokas.sdat.core.ofGenre
import com.nichokas.sdat.core.playlistSorting
import com.nichokas.sdat.core.songSorting
import com.nichokas.sdat.ui.kit.IconButton
import com.nichokas.sdat.ui.kit.SdatTheme
import com.nichokas.sdat.ui.kit.SdatType
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.launch
import uniffi.tonearm_ffi.AlbumOrder
import uniffi.tonearm_ffi.ArtistOrder
import uniffi.tonearm_ffi.FavouriteTracksPager
import uniffi.tonearm_ffi.GenreCount
import uniffi.tonearm_ffi.PlaylistOrder
import uniffi.tonearm_ffi.RecentItem
import uniffi.tonearm_ffi.RecentKind
import uniffi.tonearm_ffi.TrackOrder
import uniffi.tonearm_ffi.collectionAlbums
import uniffi.tonearm_ffi.collectionArtists
import uniffi.tonearm_ffi.collectionPlaylists
import uniffi.tonearm_ffi.favouriteTracks
import uniffi.tonearm_ffi.recents

private val sections = listOf(
    Triple("Playlists", "music.note.list", Route.CollectionPlaylists),
    Triple("Albums", "square.stack", Route.CollectionAlbums),
    Triple("Tracks", "music.note", Route.CollectionTracks),
    Triple("Artists", "music.microphone", Route.CollectionArtists),
    Triple("Downloads", "arrow.down.circle", Route.Downloads),
)

/** TIDAL's listening history, then whatever was opened on this device that it doesn't list, after the user's [changes]. */
fun recentTiles(remote: List<RecentItem>, local: List<LocalRecent>, changes: PlaylistChanges = PlaylistChanges()): List<ShelfItem> {
    val fromTidal = remote.map {
        val route = when (it.kind) {
            RecentKind.ALBUM -> Route.Album(it.id)
            RecentKind.ARTIST -> Route.Artist(it.id)
            RecentKind.PLAYLIST, RecentKind.MIX -> Route.Playlist(it.id)
        }
        ShelfItem(it.id, it.title, it.subtitle, it.coverUrl, route, round = it.kind == RecentKind.ARTIST)
    }
    val known = fromTidal.map { it.route }.toSet()
    val fromDevice = local.map {
        val route = if (it.kind == LocalRecent.Kind.Album) Route.Album(it.id) else Route.Playlist(it.id)
        ShelfItem(it.id, it.title, it.subtitle, it.coverUrl, route)
    }
    return (fromTidal + fromDevice.filterNot { it.route in known }).mapNotNull {
        when {
            it.route !is Route.Playlist -> it
            changes.isDeleted(it.route.id) -> null
            else -> it.copy(title = changes.name(it.route.id, it.title))
        }
    }
}

/** TIDAL's recents for the Collection root, kept while the tab lives. */
private class RemoteRecents {
    var items by mutableStateOf(emptyList<RecentItem>())
    var error by mutableStateOf<String?>(null)
    private var loading = false
    private var loadedAt = 0L
    var refreshing by mutableStateOf(false)
        private set

    suspend fun load(manual: Boolean = false) {
        if (loading) return
        if (!manual && loadedAt > 0L && System.currentTimeMillis() - loadedAt < RECENTS_TTL_MS) return
        loading = true
        refreshing = manual
        try {
            items = recents()
            loadedAt = System.currentTimeMillis()
            error = null
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            error = friendlyMessage(e)
        } finally {
            loading = false
            refreshing = false
        }
    }

    private companion object {
        const val RECENTS_TTL_MS = 5L * 60_000L
    }
}

@Composable
fun CollectionView() {
    val remote = rememberRetained { RemoteRecents() }
    val scope = rememberCoroutineScope()
    LaunchedEffect(remote) { remote.load() }
    val tiles = recentTiles(remote.items, Recents.items, OwnPlaylists.changes)
    CollectionPage(tiles, remote.error, remote.refreshing) { scope.launch { remote.load(manual = true) } }
}

@Composable
internal fun CollectionPage(tiles: List<ShelfItem>, error: String?, refreshing: Boolean, onRefresh: () -> Unit) {
    SdatPage(
        "My Collection",
        isRefreshing = refreshing,
        onRefresh = onRefresh,
        actions = {
            IconButton({ Live.showScanner = true }) { SdatIcon("qrcode.viewfinder", "Scan an invitation", size = 20.dp) }
        },
    ) {
        item(key = "sections") {
            Column(Modifier.padding(horizontal = ListGutter, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                sections.chunked(2).forEach { row ->
                    Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                        row.forEach { (title, symbol, route) -> SectionTile(title, symbol, Modifier.weight(1f)) { Chrome.push(route) } }
                    }
                }
            }
        }
        item(key = "recents-title") {
            Text(
                "Recent activity",
                style = SdatType.title2,
                fontWeight = FontWeight.Bold,
                modifier = Modifier.padding(start = ListGutter, end = ListGutter, top = 20.dp, bottom = 12.dp),
            )
        }
        if (error != null && tiles.isEmpty()) item(key = "recents-error") { ErrorBanner(error, Modifier.padding(horizontal = ListGutter)) }
        itemsIndexed(tiles.chunked(2), key = { i, _ -> "recents#$i" }) { _, pair ->
            Row(
                Modifier.fillMaxWidth().padding(start = ListGutter, end = ListGutter, bottom = 18.dp),
                horizontalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                pair.forEach { RecentTile(it, Modifier.weight(1f)) }
                if (pair.size == 1) Spacer(Modifier.weight(1f))
            }
        }
    }
}

@Composable
private fun SectionTile(title: String, symbol: String, modifier: Modifier, onClick: () -> Unit) {
    val colors = SdatTheme.colors
    Row(
        modifier.height(60.dp).clip(RoundedCornerShape(16.dp)).background(colors.fill).clickable(role = Role.Button, onClick = onClick).padding(horizontal = 16.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        SdatIcon(symbol, null, size = 24.dp, tint = colors.accent)
        Text(title, style = SdatType.headline, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

@Composable
private fun RecentTile(item: ShelfItem, modifier: Modifier) {
    Column(modifier.clickable(role = Role.Button) { Chrome.push(item.route) }, verticalArrangement = Arrangement.spacedBy(6.dp)) {
        BoxWithConstraints(Modifier.fillMaxWidth()) { Cover(item.cover, maxWidth, radius = 10.dp, circle = item.round) }
        Text(item.title, style = SdatType.subheadline, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
        if (item.subtitle.isNotEmpty()) {
            Text(item.subtitle, style = SdatType.caption1, color = SdatTheme.colors.secondaryContent, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}

@Composable
private fun <K : Enum<K>> CollectionSortButton(prefs: Preferences, sorting: CollectionSorting<K>) =
    SortButton(sorting.choices, prefs.sort(sorting)) { prefs.setSort(sorting, it) }

/** iOS PagedTracks with favourites: every listed track is a favourite, so their menus say so without asking. */
@Composable
fun CollectionTracksView(prefs: Preferences, open: (TrackOrder?) -> FavouriteTracksPager = ::favouriteTracks) {
    val order = songSorting.request(prefs.sort(songSorting))?.let { TrackOrder(it.by, it.direction) }
    val songs = rememberRetained(Favs.revision, order) { FavouriteSongs(open(order)) }
    // Without its own key it would share the songs' slot.
    var genre by key("genre") { rememberRetained { mutableStateOf<GenreCount?>(null) } }
    val items = songs.loader.list.items
    val shown = remember(items, genre) { items.ofGenre(genre) }
    LaunchedEffect(songs, items.size) { Favs.mark(items.map { it.track.id }) }
    LaunchedEffect(songs, genre) { songs.loader.loadsAll = genre != null }
    SdatPage("Tracks", onBack = Chrome::pop, actions = { CollectionSortButton(prefs, songSorting) }) {
        item(key = "genres") { GenreChips(songs.genres, genre) { genre = it } }
        pagedTracks(songs.loader, shown, "Tracks")
    }
}

@Composable
fun CollectionAlbumsView(prefs: Preferences) {
    val order = albumSorting.request(prefs.sort(albumSorting))?.let { AlbumOrder(it.by, it.direction) }
    val loader = rememberRetained(Favs.revision, order) { collectionAlbums(order).let { p -> PagedLoader(pager = p, next = p::nextPage) } }
    SdatPage("Albums", onBack = Chrome::pop, actions = { CollectionSortButton(prefs, albumSorting) }) {
        paged(loader, loader.list.items, { it.id }) { items, i -> AlbumRow(items[i]) }
    }
}

@Composable
fun CollectionArtistsView(prefs: Preferences) {
    val order = artistSorting.request(prefs.sort(artistSorting))?.let { ArtistOrder(it.by, it.direction) }
    val loader = rememberRetained(Favs.revision, order) { collectionArtists(order).let { p -> PagedLoader(pager = p, next = p::nextPage) } }
    SdatPage("Artists", onBack = Chrome::pop, actions = { CollectionSortButton(prefs, artistSorting) }) {
        paged(loader, loader.list.items, { it.id }) { items, i -> ArtistRow(items[i]) }
    }
}

@Composable
fun CollectionPlaylistsView(prefs: Preferences) {
    val order = playlistSorting.request(prefs.sort(playlistSorting))?.let { PlaylistOrder(it.by, it.direction) }
    // Only TIDAL knows the place of a playlist created here in another order than newest first.
    val placed = if (order == null) 0 else OwnPlaylists.changes.created.size
    val loader = rememberRetained(Favs.revision, order, placed) { collectionPlaylists(order).let { p -> PagedLoader(pager = p, next = p::nextPage) } }
    var showJoin by remember { mutableStateOf(false) }
    var showNew by remember { mutableStateOf(false) }
    SdatPage(
        "Playlists",
        onBack = Chrome::pop,
        actions = {
            CollectionSortButton(prefs, playlistSorting)
            IconButton({ showNew = true }) { SdatIcon("plus", "New playlist", size = 20.dp, tint = SdatTheme.colors.accent) }
            IconButton({ showJoin = true }) { SdatIcon("person.2", "Join a shared playlist", size = 20.dp, tint = SdatTheme.colors.accent) }
        },
    ) {
        val playlists = loader.list.items.let { if (order == null) OwnPlaylists.changes.collection(it) else OwnPlaylists.changes.apply(it) }
        paged(loader, playlists, { it.id }) { items, i -> PlaylistRow(items[i]) }
    }
    if (showJoin) JoinPlaylistSheet { showJoin = false }
    if (showNew) NewPlaylistSheet(onDismiss = { showNew = false }) { Chrome.push(Route.Playlist(it.id)) }
}
