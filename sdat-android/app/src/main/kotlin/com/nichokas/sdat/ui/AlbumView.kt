package com.nichokas.sdat.ui

import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import com.nichokas.sdat.core.Chrome
import com.nichokas.sdat.core.Downloads
import com.nichokas.sdat.core.Fmt
import com.nichokas.sdat.core.LocalRecent
import com.nichokas.sdat.core.OwnPlaylists
import com.nichokas.sdat.core.PageLoad
import com.nichokas.sdat.core.PlaylistAction
import com.nichokas.sdat.core.PlaylistSongs
import com.nichokas.sdat.core.Recents
import com.nichokas.sdat.core.Route
import com.nichokas.sdat.core.SongMove
import com.nichokas.sdat.core.SongMover
import com.nichokas.sdat.core.Sort
import com.nichokas.sdat.core.TIMED_OUT
import com.nichokas.sdat.core.artistLine
import com.nichokas.sdat.core.friendlyMessage
import com.nichokas.sdat.core.joinDot
import com.nichokas.sdat.core.mosaicCovers
import com.nichokas.sdat.core.pageThrough
import com.nichokas.sdat.core.playlistActions
import com.nichokas.sdat.core.playlistFavourite
import com.nichokas.sdat.core.songChoices
import com.nichokas.sdat.core.year
import com.nichokas.sdat.ui.kit.MenuAction
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.tonearm_ffi.AlbumDetail
import uniffi.tonearm_ffi.FavouriteKind
import uniffi.tonearm_ffi.Playlist
import uniffi.tonearm_ffi.Track
import uniffi.tonearm_ffi.TrackOrder
import uniffi.tonearm_ffi.TrackPager
import uniffi.tonearm_ffi.TrackSort
import uniffi.tonearm_ffi.album
import uniffi.tonearm_ffi.moveInPlaylist
import uniffi.tonearm_ffi.playlist
import uniffi.tonearm_ffi.playlistTracks

private const val ALBUM_DEADLINE_MS = 10_000L
private const val PLAYLIST_DEADLINE_MS = 12_000L
private const val PLAYLIST_CAP = 5000

/** Runs [op], turning a timeout or a failure into a message; a hung request can't keep a page on its skeleton. */
private suspend fun <T : Any> loadWithin(ms: Long, op: suspend () -> T): PageLoad<T> =
    withTimeoutOrNull(ms) { loadResult(op) } ?: PageLoad.Failed(TIMED_OUT)

private suspend fun <T : Any> loadResult(op: suspend () -> T): PageLoad<T> = try {
    PageLoad.Ready(op())
} catch (e: CancellationException) {
    throw e
} catch (e: Exception) {
    PageLoad.Failed(friendlyMessage(e))
}

/** Skeleton, error with retry, or [ready], inside a page that can always go back. */
@Composable
private fun <T : Any> LoadedPage(state: PageLoad<T>, onRetry: () -> Unit, ready: @Composable (T) -> Unit) = when (state) {
    is PageLoad.Ready -> ready(state.value)
    is PageLoad.Failed -> SdatPage("", onBack = Chrome::pop) { item { LoadFailed(state.message, onRetry) } }
    PageLoad.Loading -> SdatPage("", onBack = Chrome::pop) { item { DetailSkeleton() } }
}

@Composable
fun AlbumView(id: String) {
    var state by rememberRetained(id) { mutableStateOf<PageLoad<AlbumDetail>>(PageLoad.Loading) }
    var attempt by remember { mutableIntStateOf(0) }
    LaunchedEffect(id, attempt) {
        if (state is PageLoad.Ready) return@LaunchedEffect
        state = PageLoad.Loading
        state = loadWithin(ALBUM_DEADLINE_MS) { album(id) }
        (state as? PageLoad.Ready)?.let { Downloads.note(it.value) }
    }
    // Offline, the album's downloaded tracks stand in for the page, as on iOS.
    val offline = if (state is PageLoad.Failed) Downloads.tracksInAlbum(id) else emptyList()
    val album = offline.firstOrNull()?.album
    if (album != null) {
        val (artist, year) = Downloads.albumInfo(id)
        return DetailPage(
            title = album.title,
            subtitle = joinDot(artist ?: offline.first().artistLine, year),
            subtitleRoute = null,
            cover = album.coverUrlLarge ?: album.coverUrl,
            mosaic = emptyList(),
            tracks = offline,
            loadingMore = false,
            footer = "Offline – showing downloaded songs only\n" + Fmt.summary(offline.size.toUInt(), offline.sumOf { it.durationSecs }),
            favourite = null,
            numbered = false,
            ownPlaylistId = null,
            onRemoved = {},
            onRetry = { attempt++ },
        )
    }
    LoadedPage(state, onRetry = { attempt++ }) { d ->
        val a = d.album
        LaunchedEffect(a.id) { Recents.add(LocalRecent(LocalRecent.Kind.Album, a.id, a.title, a.artistLine, a.coverUrl)) }
        DetailPage(
            title = a.title,
            subtitle = joinDot(a.artistLine, year(a.releaseDate)),
            subtitleRoute = a.artists.firstOrNull()?.let { Route.Artist(it.id) },
            cover = a.coverUrlLarge ?: a.coverUrl,
            coverVideo = a.coverVideoUrl,
            mosaic = emptyList(),
            tracks = d.tracks,
            loadingMore = false,
            footer = Fmt.summary(a.trackCount, a.durationSecs),
            favourite = FavouriteKind.ALBUM to a.id,
            numbered = true,
            ownPlaylistId = null,
            onRemoved = {},
        )
    }
}

internal data class PlaylistPage(
    val playlist: Playlist,
    val loadingMore: Boolean = true,
    val paginationError: String? = null,
    /** Every song is in. */
    val complete: Boolean = false,
)

// A page that closed before its last moves were sent and opens again must not load the order before them.
private val songMoves = mutableMapOf<String, Mutex>()

/**
 * A playlist page's data. Its pages keep streaming in while another page is pushed over it, and stop once it is
 * popped.
 */
internal class PlaylistModel(
    private val id: String,
    private val scope: CoroutineScope = MainScope(),
    private val moveScope: CoroutineScope = Chrome.actionScope,
    private val header: suspend () -> Playlist = { playlist(id) },
    private val open: (TrackOrder?) -> TrackPager = { playlistTracks(id, it) },
    private val sendMove: suspend (SongMove) -> Unit = { moveInPlaylist(id, it.trackId, it.itemId, it.before) },
    private val loadOwn: suspend () -> Unit = { OwnPlaylists.load() },
    private val flash: (String) -> Unit = Chrome::flash,
) : AutoCloseable {
    private val session = OwnPlaylists.session
    private val moves = songMoves.getOrPut(id) { Mutex() }
    private var job: Job? = null
    private var pager: TrackPager? = null
    private var firstPage: Deferred<PageLoad<List<Track>>>? = null
    private var tracksFetched = 0
    private var closed = false

    /** Null for the playlist's own order. */
    var sort by mutableStateOf<Sort<TrackSort>?>(null)
        private set

    /** A new one for each order. Its moves outlive it: leaving the list right after a drag must not lose the drag. */
    var mover by mutableStateOf(newMover())
        private set
    var state by mutableStateOf<PageLoad<PlaylistPage>>(PageLoad.Loading)
        private set

    /** Songs can only be moved in the playlist's own order. */
    val canReorder get() = sort == null && (state as? PageLoad.Ready)?.value?.complete == true && !mover.stale && mover.songs.shown.size > 1

    private var lastInOwnOrder = emptyList<Track>()

    /** The songs of the artwork, which doesn't change with the order. */
    val artwork get() = mover.songs.shown.takeIf { sort == null && it.isNotEmpty() } ?: lastInOwnOrder

    /** Starts loading unless a load is running or done. */
    fun load() {
        if (job?.isActive == true || state is PageLoad.Ready) return
        state = PageLoad.Loading
        // Kept out of the job: the ownership lookup has no deadline and must not hold off a Retry.
        scope.launch { loadOwn() }
        job = scope.launch {
            val currentPager = pager ?: openPager()
            if (currentPager == null) {
                state = PageLoad.Failed(TIMED_OUT)
                return@launch
            }
            val read = firstPage ?: scope.async { loadResult { currentPager.nextPage().orEmpty() } }.also { firstPage = it }
            val first = async { withTimeoutOrNull(PLAYLIST_DEADLINE_MS) { read.await() } }
            val playlist = when (val result = loadWithin(PLAYLIST_DEADLINE_MS) { header() }) {
                is PageLoad.Ready -> result.value
                is PageLoad.Failed -> {
                    first.cancel()
                    closePager()
                    state = result
                    return@launch
                }
                PageLoad.Loading -> return@launch
            }
            val songs = first.await()
            if (songs == null) {
                state = PageLoad.Failed(TIMED_OUT)
                return@launch
            }
            firstPage = null
            when (songs) {
                is PageLoad.Ready -> {
                    mover.songs = PlaylistSongs(songs.value)
                    tracksFetched = songs.value.size
                    state = PageLoad.Ready(PlaylistPage(playlist))
                    loadMore()
                }
                is PageLoad.Failed -> state = songs
                PageLoad.Loading -> closePager()
            }
        }
    }

    /** Starts over from the first page of another order. */
    fun sort(by: Sort<TrackSort>?) {
        if (by == sort) return
        job?.cancel()
        closePager()
        lastInOwnOrder = artwork
        sort = by
        mover = newMover()
        tracksFetched = 0
        state = state.mapReady { PlaylistPage(it.playlist) }
        job = scope.launch { loadMore() }
    }

    /** Null when the moves the own order waits for take too long. */
    private suspend fun openPager(): TrackPager? {
        if (sort == null && withTimeoutOrNull(PLAYLIST_DEADLINE_MS) { moves.withLock { } } == null) return null
        return open(sort?.let { TrackOrder(it.by, it.direction) }).also { pager = it }
    }

    private fun newMover() = SongMover(moveScope, ::send, ::reload, flash, moves)

    fun retryMore() {
        if (job?.isActive == true || (state as? PageLoad.Ready)?.value?.paginationError == null) return
        job = scope.launch { loadMore() }
    }

    private suspend fun loadMore() {
        state = state.mapReady { it.copy(loadingMore = true, paginationError = null) }
        var complete = false
        val error = try {
            val currentPager = pager ?: openPager()
            if (currentPager == null) {
                TIMED_OUT
            } else {
                complete = pageThrough(tracksFetched, PLAYLIST_CAP, currentPager::nextPage) { page ->
                    tracksFetched += page.size
                    mover.songs = mover.songs.loaded(page)
                }
                null
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            friendlyMessage(e)
        }
        if (error == null) closePager()
        state = state.mapReady { it.copy(loadingMore = false, paginationError = error, complete = complete) }
    }

    fun removed(itemId: String) {
        mover.songs = mover.songs.removed(itemId)
    }

    private suspend fun send(move: SongMove) {
        // Deleting the playlist also settles the moves behind it.
        if (!OwnPlaylists.changes.isDeleted(id)) {
            OwnPlaylists.inSession(session) { sendMove(move) }
        }
    }

    private suspend fun reload(): List<Track>? {
        if (closed || sort != null) return null
        return try {
            val songs = mutableListOf<Track>()
            val all = open(null).use { pageThrough(0, PLAYLIST_CAP, it::nextPage) { page -> songs += page } }
            songs.takeIf { all }
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            null
        }
    }

    private fun closePager() {
        firstPage?.cancel()
        firstPage = null
        pager?.close()
        pager = null
    }

    override fun close() {
        closed = true
        scope.cancel()
        closePager()
    }
}

/** Header and first page render together; the remaining pages stream in behind. */
@Composable
fun PlaylistView(id: String) {
    val model = rememberRetained(id) { PlaylistModel(id) }
    LaunchedEffect(model) { model.load() }
    LoadedPage(model.state, onRetry = model::load) { page ->
        val pl = OwnPlaylists.changes.apply(page.playlist)
        val songs = model.mover.songs.shown
        val editable = OwnPlaylists.contains(pl.id)
        val own = OwnPlaylists.owns(pl.id)
        var showCollaborators by remember { mutableStateOf(false) }
        var showEdit by remember { mutableStateOf(false) }
        var showDelete by remember { mutableStateOf(false) }
        var reordering by remember { mutableStateOf(false) }
        val list = rememberLazyListState()
        val sortBy: (Sort<TrackSort>?) -> Unit = {
            model.sort(it)
            reordering = false
            list.requestScrollToItem(0)
        }
        LaunchedEffect(pl.id, pl.title) {
            Recents.add(LocalRecent(if (pl.isMix) LocalRecent.Kind.Mix else LocalRecent.Kind.Playlist, pl.id, pl.title, pl.creator.orEmpty(), pl.coverUrl))
        }
        val menu = playlistActions(pl.isMix, editable, own).map { action ->
            when (action) {
                PlaylistAction.Reorder -> MenuAction("Reorder songs", "chevron.up.chevron.down", enabled = model.canReorder, onClick = { reordering = true })
                PlaylistAction.Collaborators -> MenuAction("Collaborators", "person.2", onClick = { showCollaborators = true })
                PlaylistAction.EditDetails -> MenuAction("Edit details", "pencil", onClick = { showEdit = true })
                PlaylistAction.Delete -> MenuAction("Delete playlist", "trash", destructive = true, separatorBefore = true, onClick = { showDelete = true })
            }
        }
        DetailPage(
            title = pl.title,
            subtitle = if (own) "My playlist" else joinDot(pl.creator, if (pl.isMix) "Mix" else "Playlist"),
            subtitleRoute = null,
            cover = pl.coverUrlLarge ?: pl.coverUrl,
            mosaic = mosaicCovers(model.artwork.map { it.album?.coverUrl }),
            tracks = songs,
            loadingMore = page.loadingMore,
            footer = listOfNotNull(Fmt.summary(pl.trackCount, pl.durationSecs), Fmt.updated(pl.updatedAt)).joinToString("\n"),
            favourite = playlistFavourite(pl.isMix, own)?.let { it to pl.id },
            numbered = false,
            ownPlaylistId = if (editable) pl.id else null,
            onRemoved = model::removed,
            paginationError = page.paginationError,
            onRetryMore = model::retryMore,
            menu = menu,
            reorder = if (reordering && editable && model.canReorder) rememberPlaylistRows(songs, model.mover::move) else null,
            onReordered = { reordering = false },
            listState = list,
            sortButton = {
                if (!pl.isMix) {
                    val playlistOrder = MenuAction("Playlist order", "checkmark".takeIf { model.sort == null }, onClick = { sortBy(null) })
                    SortButton(songChoices, model.sort, first = listOf(playlistOrder), onSort = sortBy)
                }
            },
        )
        if (showCollaborators) CollaboratorsSheet(pl) { showCollaborators = false }
        if (showEdit) EditPlaylistSheet(pl) { showEdit = false }
        if (showDelete) DeletePlaylistDialog(pl) { showDelete = false }
    }
}

private fun <T> PageLoad<T>.mapReady(f: (T) -> T): PageLoad<T> = if (this is PageLoad.Ready) PageLoad.Ready(f(value)) else this
