package com.nichokas.sdat.core

import android.content.Context
import android.net.Uri
import android.os.SystemClock
import android.util.Log
import androidx.annotation.OptIn
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.ForwardingSimpleBasePlayer
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.common.MimeTypes
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.SimpleBasePlayer
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.DefaultLoadControl
import androidx.media3.exoplayer.ExoPlayer
import com.google.common.util.concurrent.Futures
import com.google.common.util.concurrent.ListenableFuture
import com.nichokas.sdat.ui.TrackPlayer
import java.io.File
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.job
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.launch
import uniffi.tonearm_ffi.CachedTrack
import uniffi.tonearm_ffi.Gain
import uniffi.tonearm_ffi.Mix
import uniffi.tonearm_ffi.Quality
import uniffi.tonearm_ffi.Shuffle
import uniffi.tonearm_ffi.Stream
import uniffi.tonearm_ffi.Track
import uniffi.tonearm_ffi.VolumeNormalization
import uniffi.tonearm_ffi.homeMixes
import uniffi.tonearm_ffi.liveGuestFills
import uniffi.tonearm_ffi.stream
import uniffi.tonearm_ffi.trackRadio

/** The app's single player: the iOS Player's queues, the current track from the core's stream URL with the next one
 * preloaded behind it, scrobbling, and the queue saved across restarts. */
// ForwardingSimpleBasePlayer, which the session player is built on, is still marked unstable.
@OptIn(UnstableApi::class)
class Playback(context: Context, private val prefs: Preferences, secrets: Secrets) : TrackPlayer {
    private val scope = MainScope()
    private val bitPerfectOutput = BitPerfectOutput(context, prefs.bitPerfect)
    private val player = ExoPlayer.Builder(context, BitPerfectRenderers(context, bitPerfectOutput))
        .setAudioAttributes(
            AudioAttributes.Builder().setUsage(C.USAGE_MEDIA).setContentType(C.AUDIO_CONTENT_TYPE_MUSIC).build(),
            true,
        )
        .setHandleAudioBecomingNoisy(true)
        .setLoadControl(
            DefaultLoadControl.Builder()
                // A long buffer rides out a poor network; playback starts at 1.5 s buffered and resumes at 3 s, so a
                // stall does not repeat at once.
                .setBufferDurationsMs(60_000, 180_000, 1_500, 3_000)
                // Hi-res FLAC runs near 1 MB/s, so the default 13 MB would cap the buffer near 15 s. The byte target
                // also caps the minimum, so a hi-res buffer never holds more than 64 MiB of heap.
                .setTargetBufferBytes(64 shl 20)
                .setPrioritizeTimeOverSizeThresholds(false)
                .build(),
        )
        .build()
    internal val liveEngine: LiveEngine = LiveEngine(object : LivePlaybackPort {
        override val currentId get() = track?.id
        override val engineId get() = player.currentMediaItem?.mediaId
        override val requested get() = player.playWhenReady
        override val advancing get() = player.isPlaying
        override val logicalPlaying get() = playing
        override val loading get() = this@Playback.loading
        override val fetching get() = this@Playback.fetching
        override val hasError get() = error != null
        override val suppressed get() = player.playbackSuppressionReason != Player.PLAYBACK_SUPPRESSION_REASON_NONE
        override val idle get() = player.playbackState == Player.STATE_IDLE
        override val ended get() = player.playbackState == Player.STATE_ENDED
        override val ready get() = player.playbackState == Player.STATE_READY
        override val failed get() = player.playerError != null
        override val positionMs get() = player.currentPosition
        override val logicalPositionMs get() = (position * 1000).toLong()
        override val durationMs get() = player.duration.takeIf { it > 0 } ?: (this@Playback.duration * 1000).toLong()
        override val bufferedMs get() = player.bufferedPosition
        override val isLocal get() = origin != Origin.NETWORK

        override fun playEngine() = player.play()
        override fun pauseEngine() = player.pause()
        override fun seekEngine(ms: Long) = player.seekTo(ms)
        override fun setLogicalPosition(ms: Long) { position = ms / 1000.0 }
        override fun setLogicalPlaying(playing: Boolean) { this@Playback.playing = playing }
        override fun requestPause() = this@Playback.pause()
        override fun seek(ms: Long) = this@Playback.seek(ms / 1000.0)
        override fun toggle() = this@Playback.toggle()
        override fun load(track: Track, atMs: Long, playing: Boolean) = loadLiveTrack(track, atMs, playing)
        override fun followingChanged() {
            syncNext()
            if (!liveEngine.liveFollowing) setLiveCacheQueue(emptyList()) else syncLiveCache()
        }
        override fun prepareLiveJoin() = stop()
        override fun resumeFromCache() = this@Playback.resumeFromCache()
    }, scope, SystemClock::uptimeMillis)
    private var request: Job? = null
    private val pendingWait = AdvanceWait()
    private val queue = PlayQueue<Track> { it.id }
    private var infinite: Shuffle? = null
    private var refilling: Deferred<Boolean>? = null
    private val autoplay = Autoplay(
        queue,
        scope,
        end = { queueEnd(queue, entry, prefs.autoplay, endless, liveEngine.liveFollowing, awaitingUpNext) },
        online = { Connectivity.online },
        radio = ::radioPages,
        extended = ::changed,
    )
    private val scrobbler = Scrobbler(prefs, secrets)
    private var listen: Listen? = null
    /** The track whose stream is being fetched or already sits behind the current item; [preloaded] once it does. */
    private var preloading: Track? = null
    private var preloaded: Preloaded? = null
    private var preload: Job? = null
    /** The cold current track going into the cache after the next one, so playing it again starts from disk; one try
     * per entry. */
    private var replay: Job? = null
    /** Upcoming tracks in a Listen Together session pre-cached on disk (never added to ExoPlayer's queue). */
    private var liveCacheQueue: List<Track> = emptyList()
    private var liveFill: Job? = null
    private val fills = CacheFills(context, player, scope, prefs) { (duration * 1000).toLong() }
    private val saver = QueueSaver(context.filesDir, scope)
    private var restoring = true
    /** A Discover queue without its endless source, restored or played before the home mixes loaded, until
     * [resumeInfinite] gives it one. */
    private var awaitingMixes = false
    /** Home mixes that arrived while the saved queue was still loading. */
    private var pendingMixes: List<Mix>? = null
    /** Bumped whenever a queue entry starts, even the same track again: a refill that waited can tell a newer play
     * took over, and the player sheet drops a drag meant for the previous entry. */
    var entry by mutableIntStateOf(0)
        private set
    /** The base queue a Handoff resume restored, until what follows its track is appended. Any new list replaces it;
     * a restart or a repeat keeps it. */
    private var resumedBase: List<Track>? = null
    /** Bumped by every play or pause command, so a late handoff result knows the user acted. */
    var controls = 0
        private set

    val track get() = queue.current
    override val current get() = track
    var playing by mutableStateOf(false)
        private set
    override val isPlaying get() = playing
    val userQueue get() = queue.userQueue
    val upNext get() = queue.upNext
    internal val userQueueSlice get() = queue.userSlice
    internal val upcomingQueueSlice get() = queue.upcomingSlice
    val played get() = queue.played
    val shuffle get() = queue.shuffle
    val repeat get() = queue.repeat
    val source get() = queue.source
    /** Keeps the previous track's value until the new stream's real sound is known. */
    private var shownSound by mutableStateOf<Sound?>(null)
    val badge get() = shownSound ?: Sound.Stereo(prefs.streamingQuality)
    val streamingQuality get() = prefs.streamingQuality
    private var fetching by mutableStateOf(false)
    private var buffering by mutableStateOf(false)
    private val busy get() = fetching || pendingWait.active
    val loading: Boolean get() = busy || buffering || liveEngine.aligning
    var error by mutableStateOf<String?>(null)
        private set
    var origin by mutableStateOf(Origin.NETWORK)
        private set
    private val loudness = Loudness(player, prefs)
    var position by mutableStateOf(0.0)
        private set
    var duration by mutableStateOf(0.0)
        private set
    val progress get() = progress(position, duration)
    private var ticker: Job? = null
    private var refetched: Pair<String, Long>? = null

    /** What the MediaSession drives: the player, with next/previous going through this queue (ExoPlayer holds only
     * the current track and the preloaded one). */
    inner class SessionPlayer : ForwardingSimpleBasePlayer(player) {
        /** For changes ExoPlayer never sees: the restored queue landing, a seek or a new track before its stream. */
        fun refresh() = invalidateState()

        override fun getState(): State {
            val state = super.getState()
            val t = track
            val commands = sessionCommands(state.availableCommands.toIntSet(), hasTrack = t != null, emptyTimeline = state.timeline.isEmpty)
                .toPlayerCommands()
            val direct = bitPerfect is BitPerfectState.Active
            val volume = if (direct && loudness.controllerVolume > 0f) 1f else loudness.controllerVolume
            val builder = state.buildUpon().setAvailableCommands(commands).setVolume(volume).setUnmuteVolume(loudness.unmuteVolume)
            val holdingOldStream = state.playbackState == Player.STATE_IDLE && player.currentMediaItem?.mediaId != t?.id
            if (t != null && (state.timeline.isEmpty || fetching || holdingOldStream)) {
                builder.showUnloadedTrack(t, position, this@Playback.duration)
            }
            return builder.build()
        }

        private fun Player.Commands.toIntSet(): Set<Int> = buildSet(size()) {
            for (i in 0 until size()) add(get(i))
        }

        private fun Set<Int>.toPlayerCommands(): Player.Commands =
            Player.Commands.Builder().apply { forEach(::add) }.build()

        override fun handleSetVolume(volume: Float, volumeOperationType: Int): ListenableFuture<*> {
            loudness.setControllerVolume(volume)
            return Futures.immediateVoidFuture()
        }

        override fun handleSeek(mediaItemIndex: Int, positionMs: Long, seekCommand: Int): ListenableFuture<*> {
            when (seekAction(seekCommand, mediaItemIndex, player.currentMediaItemIndex)) {
                Seek.Next -> Live.userNext()
                Seek.Previous -> if (!Live.guestRefuses()) previous()
                // Through [seek], so a seek while paused is kept and saved.
                Seek.InCurrent -> {
                    val secs = if (positionMs == C.TIME_UNSET) 0.0 else positionMs / 1000.0
                    if (!Live.userSeek(secs)) seek(secs)
                }
                Seek.Ignore -> {}
            }
            return Futures.immediateVoidFuture()
        }

        override fun handleSetPlayWhenReady(playWhenReady: Boolean): ListenableFuture<*> {
            if (Live.isGuest) {
                if (playWhenReady) Live.userPlay() else Live.userPause()
            } else if (!Live.refusesOffline()) {
                // Notification and headset play/pause count as user commands too.
                controls++
                if (playWhenReady) resumeCurrent() else player.pause()
            }
            return Futures.immediateVoidFuture()
        }

        // The session prepares a stopped player when play is pressed. Stopped means the stream failed, a controller
        // stopped it or nothing was loaded yet (a restored queue); the item left in the player may still be the
        // previous track's stream, so the current track starts again where it was.
        override fun handlePrepare(): ListenableFuture<*> {
            if (!Live.refusesOffline() && !busy) track?.let { start(it, play = player.playWhenReady, resumeAt = position) }
            return Futures.immediateVoidFuture()
        }

        // A stream or refill still in flight would prepare() and play after the stop.
        override fun handleStop(): ListenableFuture<*> {
            if (Live.refusesOffline()) return Futures.immediateVoidFuture()
            cancelFetch()
            pendingWait.cancel()
            autoplay.drop()
            dropPreload()
            dropReplay()
            // A guest's start may still be aligning; left set, it reads as loading and the follower never reloads.
            liveEngine.cancelLive()
            player.playWhenReady = false
            return super.handleStop()
        }
    }

    val sessionPlayer = SessionPlayer()

    private val restore = scope.launch {
        val saved = saver.load()
        restoring = false
        // Anything played meanwhile wins, and is saved now that persisting is on. A Discover queue among it still
        // waits for its source.
        if (track != null) {
            persist()
            pendingMixes?.let(::resumeInfinite)
            pendingMixes = null
            return@launch
        }
        if (saved == null) return@launch
        val (state, queued) = saved
        queue.restore(queued, state)
        awaitingMixes = queued?.endless == true
        duration = state.current.durationSecs.toDouble()
        position = maxOf(0.0, minOf(state.position, if (duration > 0) duration - 1 else state.position))
        pendingMixes?.let(::resumeInfinite)
        pendingMixes = null
        sessionPlayer.refresh()
    }

    init {
        bitPerfectOutput.onDacArrived = ::reroute
        bitPerfectOutput.onRouteChanged = sessionPlayer::refresh
        scope.launch { snapshotFlow { prefs.bitPerfect }.collect(::applyBitPerfect) }
        // The last track may have started offline: its radio is asked for once there is a network.
        scope.launch { snapshotFlow { Connectivity.online }.collect { if (it) autoplay.sync() } }
        player.addListener(object : Player.Listener {
            // The requested state, so the icon matches what a tap does even while audio focus suppresses output.
            override fun onEvents(player: Player, events: Player.Events) {
                liveEngine.syncPlaying()
                tick()
                if (
                    events.containsAny(
                        Player.EVENT_PLAY_WHEN_READY_CHANGED,
                        Player.EVENT_IS_PLAYING_CHANGED,
                        Player.EVENT_PLAYBACK_STATE_CHANGED,
                        Player.EVENT_POSITION_DISCONTINUITY,
                        Player.EVENT_MEDIA_ITEM_TRANSITION,
                        Player.EVENT_PLAYBACK_SUPPRESSION_REASON_CHANGED,
                    )
                ) {
                    onLiveHostChange?.invoke()
                }
            }

            override fun onPlayWhenReadyChanged(playWhenReady: Boolean, reason: Int) {
                liveEngine.playRequestChanged(playWhenReady, reason in systemPauses)
            }

            override fun onIsPlayingChanged(isPlaying: Boolean) {
                ticker?.cancel()
                // iOS's periodic time observer runs every 0.25 s.
                if (isPlaying) ticker = scope.launch { while (true) { tick(); delay(250) } }
                persist()
            }

            override fun onMediaItemTransition(item: MediaItem?, reason: Int) {
                val next = preloading
                val p = preloaded
                if (reason == Player.MEDIA_ITEM_TRANSITION_REASON_AUTO && next != null && p != null && item == p.item) adopt(next, p.source)
            }

            override fun onPlaybackStateChanged(state: Int) {
                buffering = state == Player.STATE_BUFFERING
                if (state == Player.STATE_READY && !fetching) liveEngine.clearLoadPosition()
                // A Listen Together guest waits for the host's next track instead of advancing.
                if (state == Player.STATE_ENDED) if (liveEngine.liveFollowing) player.pause() else advance(auto = true)
            }

            override fun onPlayerError(e: PlaybackException) {
                val t = track ?: return fail(e.errorCodeName)
                // Counts deep sleep, which uptime skips: the expiry follows a pause of hours.
                val now = SystemClock.elapsedRealtime()
                // A broken download or cached copy spends no budget: only the online stream can help, and a removed
                // cached copy is not played again.
                if (origin == Origin.CACHED) {
                    Log.w("SDAT/audio-cache", "cached track ${t.id} failed to play (${e.errorCodeName}); streaming it instead")
                    AudioCache.remove(t.id)
                    // The online stream that replaces it gets a refetch of its own.
                    refetched = null
                }
                if (origin == Origin.NETWORK) {
                    if (!refetchDue(refetched, t.id, now)) return fail(e.errorCodeName)
                    refetched = t.id to now
                }
                // A guest still aligning has the player parked paused, so the new item aligns again like a fresh start. A
                // failed stream goes on from a whole cached copy when there is one, as in a dead zone.
                restart(t, liveEngine.loadResumeAtMs?.let { it / 1000.0 } ?: position, online = origin == Origin.DOWNLOADED, play = player.playWhenReady || liveEngine.aligning)
            }
        })
    }

    override fun play(tracks: List<Track>, startAt: Int, from: String?) {
        if (Live.refusesOffline()) return
        val t = queue.play(tracks, startAt, from) ?: return
        replaceInfinite(null)
        start(t)
    }

    override fun playInOrder(tracks: List<Track>, from: String?) {
        if (Live.refusesOffline()) return
        val t = queue.playInOrder(tracks, from) ?: return
        replaceInfinite(null)
        start(t)
    }

    /** Shuffle stays on for later lists, like iOS. */
    override fun playShuffled(tracks: List<Track>, from: String?) {
        if (Live.refusesOffline()) return
        val t = queue.playShuffled(tracks, from) ?: return
        replaceInfinite(null)
        start(t)
    }

    /** Tapping a Discover cover: that song, the rest of the visible pool, then the endless Discover shuffle. */
    fun playDiscover(t: Track, pool: List<Track>, mixes: List<Mix>) {
        if (Live.refusesOffline()) return
        queue.discover(t, pool.filter { it.streamable })
        replaceInfinite(mixes.takeIf { it.isNotEmpty() }?.let(::Shuffle))
        awaitingMixes = mixes.isEmpty()
        start(t)
    }

    /** Discover's shuffle: the endless queue alone. The current track plays on until its first batch arrives. */
    fun playInfinite(mixes: List<Mix>) {
        if (Live.refusesOffline()) return
        val source = Shuffle(mixes)
        replaceInfinite(source)
        // Held as the pending refill, so a refill for the old queue waits for it and a later replace frees the
        // source only after it returns.
        val job = scope.async {
            val batch = try {
                source.nextBatch(10u).filter { it.streamable }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                // A track still playing is left alone: an error would make the next tap a retry.
                if (infinite === source) friendlyMessage(e).let { if (track == null) error = it else Chrome.flash(it) }
                emptyList()
            }
            if (infinite !== source) return@async false
            val first = queue.startInfinite(batch)
            if (first == null) {
                // Nothing to play: the current queue goes on, and ends, without Discover's source. This job is
                // finishing, so the replace must not cancel it under whoever awaits it.
                if (refilling === coroutineContext.job) refilling = null
                replaceInfinite(null)
                return@async false
            }
            start(first)
            true
        }
        refilling = job
        job.invokeOnCompletion { if (refilling === job) refilling = null }
    }

    /** Inserts at [offset] in the user queue (Listen Together's Play Next run). */
    fun insertUpNext(track: Track, offset: Int) {
        if (this.track == null) return play(listOf(track))
        queue.insertUser(track, offset)
        changed()
    }

    override fun playNext(tracks: List<Track>) {
        if (tracks.isEmpty() || Live.refusesOffline()) return
        // With nothing playing the list starts from its first track, not from its end.
        if (track == null) return play(tracks)
        queue.playNext(tracks)
        changed()
    }

    override fun addToQueue(tracks: List<Track>) {
        if (tracks.isEmpty() || Live.refusesOffline()) return
        if (track == null) return play(tracks)
        queue.addToQueue(tracks)
        changed()
    }

    fun jumpToUpNext(offset: Int) {
        if (Live.refusesOffline()) return
        queue.jumpToUpNext(offset)?.let { start(it) }
    }

    fun jumpToUser(offset: Int) {
        if (Live.refusesOffline()) return
        queue.jumpToUser(offset)?.let { start(it) }
    }

    internal fun moveQueueTrack(slice: QueueSlice<Track>, from: Int, to: Int): Boolean {
        if (Live.isGuest || Live.refusesOffline() || !queue.move(slice, from, to)) return false
        changed()
        return true
    }

    /** Listen Together host: a guest's move, which may cross from the user queue to up next or back. */
    internal fun moveQueueTrack(slice: QueueSlice<Track>, from: Int, to: QueueSection, at: Int): Boolean {
        if (slice.section == to) return moveQueueTrack(slice, from, at)
        val t = slice.tracks.getOrNull(from) ?: return false
        // One change, so no queue without the track is published in between.
        if (Live.isGuest || Live.refusesOffline() || !queue.remove(slice, from)) return false
        when (to) {
            QueueSection.User -> queue.insertUser(t, at)
            QueueSection.UpNext -> queue.insertUpcoming(t, at)
        }
        changed()
        return true
    }

    internal fun removeQueueTrack(slice: QueueSlice<Track>, offset: Int): Boolean {
        if (Live.isGuest || Live.refusesOffline() || !queue.remove(slice, offset)) return false
        changed()
        return true
    }

    /** An endless queue keeps the source's order. */
    fun setShuffle(on: Boolean) {
        if (Live.refusesOffline()) return
        queue.setShuffle(on, reorder = !endless)
        changed()
    }

    fun cycleRepeat() {
        if (Live.refusesOffline()) return
        queue.cycleRepeat()
        changed()
    }

    fun setStreamingQuality(q: Quality) = changeStreamRequest { prefs.streamingQuality = q }

    fun setDolbyAtmos(on: Boolean) = changeStreamRequest { prefs.dolbyAtmos = on }

    /** Reloads the current stream at the same position when [change] alters [Preferences.streamRequest], and keeps
     * downloaded playback going. */
    private fun changeStreamRequest(change: () -> Unit) {
        val before = prefs.streamRequest
        change()
        if (prefs.streamRequest == before) return
        val t = track ?: return
        if (origin == Origin.DOWNLOADED && Downloads.localStream(t.id) != null) {
            if (preloaded?.source?.origin != Origin.DOWNLOADED) {
                dropPreload()
                syncPreload()
            }
            syncLiveCache()
            return
        }
        restart(t, position)
    }

    /** The same play goes on from [at] with another stream, so it keeps what it counted towards its scrobble. */
    private fun restart(t: Track, at: Double, online: Boolean = false, play: Boolean = player.playWhenReady) {
        val heard = listen
        start(t, play = play, resumeAt = at, online = online)
        heard?.let { listen = it }
    }

    /** Settings: the preload follows the switch at once. */
    fun setPreloadNext(on: Boolean) {
        prefs.preloadNext = on
        syncPreload()
    }

    fun setAutoplay(on: Boolean) {
        prefs.autoplay = on
        autoplay.sync()
    }

    fun setVolumeNormalization(n: VolumeNormalization) = loudness.setMode(n)

    val bitPerfect get() = bitPerfectOutput.state(prefs.bitPerfect)

    /** Also changes [Preferences.streamRequest] when Dolby Atmos is on. */
    fun setBitPerfect(on: Boolean) {
        prefs.bitPerfect = on
        applyBitPerfect(prefs.bitPerfect)
    }

    private fun applyBitPerfect(on: Boolean) {
        if (bitPerfectOutput.wanted == on) return
        bitPerfectOutput.setWanted(on)
        loudness.normalize()
        reroute()
    }

    /** Sets the loaded or loading track up again, so its stream, decoder and AudioTrack follow the bit-perfect output.
     * A guest still aligning keeps its play intent, so the new start aligns again. */
    private fun reroute() {
        if (pendingWait.active) return
        val t = track ?: return
        if (fetching || player.currentMediaItem?.mediaId == t.id) {
            restart(t, liveEngine.loadResumeAtMs?.div(1000.0) ?: position, play = player.playWhenReady || liveEngine.aligning)
        }
    }

    /** The track before or after the current one in the queue is from its album. */
    private fun inAlbum(): Boolean {
        val i = queue.index ?: return false
        val album = track?.album?.id ?: return false
        return listOf(i - 1, i + 1).any { queue.tracks.getOrNull(it)?.album?.id == album }
    }

    private var mixesJob: Job? = null

    /** Asks for the home mixes while a Discover queue restored or taken over waits for its source, since Discover
     * may have none loaded: without it, playback ends with the tracks it has. */
    private fun fetchMixes() {
        mixesJob?.cancel()
        mixesJob = scope.launch {
            var pause = 2_000L
            while (awaitingMixes && infinite == null) {
                val mixes = try { homeMixes() } catch (e: CancellationException) { throw e } catch (e: Exception) { emptyList() }
                if (mixes.isNotEmpty()) return@launch resumeInfinite(mixes)
                delay(pause)
                pause = minOf(pause * 2, 60_000L)
            }
        }
    }

    /** Gives a Discover queue its endless source once the home mixes load. */
    fun resumeInfinite(mixes: List<Mix>) {
        if (restoring) {
            pendingMixes = mixes
            return
        }
        if (!awaitingMixes || infinite != null || mixes.isEmpty()) return
        replaceInfinite(Shuffle(mixes))
        refillIfNeeded()
    }

    fun next() {
        if (track != null) advance(auto = false)
    }

    fun previous() {
        if (track == null) return
        val prev = if (position > 3) null else queue.previous()
        if (prev == null) seek(0.0) else start(prev)
    }

    /** Seeks immediately once loaded, or moves the start position of an in-flight stream fetch. A wait for more songs
     * gives way to it. */
    fun seek(secs: Double) {
        val t = track
        if (t == null || !secs.isFinite()) return
        val waiting = pendingWait.active
        val loaded = player.playbackState != Player.STATE_IDLE && player.currentMediaItem?.mediaId == t.id
        val mode = seekMode(waiting = waiting, fetching = fetching, loaded = loaded, liveFollowing = liveEngine.liveFollowing)
        if (mode == SeekMode.Ignore) return
        controls++
        val to = clampSeek(secs, duration)
        if (mode == SeekMode.Restart) return restart(t, to)
        val toMs = (to * 1000).toLong()
        if (mode == SeekMode.Immediate) {
            pendingWait.cancel()
            player.seekTo(toMs)
        }
        liveEngine.updateLoadPosition(toMs)
        position = to
        persist()
        if (waiting) syncNext()
    }

    private fun advance(auto: Boolean, play: Boolean = true) {
        // A fetch that failed or was held back while offline is tried now.
        autoplay.sync()
        when (
            advanceAction(
                auto = auto,
                repeat = queue.repeat,
                hasNext = queue.upNext.isNotEmpty() || queue.userQueue.isNotEmpty(),
                canRefill = infinite != null || autoplay.fetching,
                awaitingMixes = awaitingMixes,
                awaitingUpNext = awaitingUpNext,
            )
        ) {
            Advance.Stop -> return stopAtEnd()
            Advance.Queue -> {
                val t = queue.advance(manual = !auto) ?: return stopAtEnd()
                val p = preloaded
                if (t === preloading && p != null) {
                    // A Next to the preloaded track plays the item already behind the current one.
                    preloading = null
                    preloaded = null
                    player.seekTo(1, 0)
                    player.removeMediaItem(0)
                    player.playWhenReady = play
                    if (player.playbackState == Player.STATE_IDLE) player.prepare()
                    error = null
                    began(t, p.source)
                    return
                }
                if (auto && t === track && player.currentMediaItem?.mediaId == t.id) {
                    // Repeat-one, or a one-track queue on repeat-all: the ended item plays again without a new fetch.
                    pendingWait.cancel()
                    player.seekToDefaultPosition()
                    player.playWhenReady = play
                    position = 0.0
                    entry++
                    listen = newListen(t)
                    persist()
                    started(t)
                    return
                }
                start(t, play)
                return
            }
            Advance.Wait -> {}
        }
        // Restored or taken over, and its source is not here yet: asked for now.
        if (awaitingMixes && infinite == null && mixesJob?.isActive != true) fetchMixes()
        val from = track
        val entryBefore = entry
        // Like a skip to a queued track: the old one goes quiet, and a play or pause tapped while the refill loads
        // decides how the next one starts.
        if (!auto) {
            cancelFetch()
            player.stop()
            player.playWhenReady = true
        }
        pendingWait.launchOrJoin(scope, auto) {
            // A handoff's own tracks come first, when they are still on their way, and a Discover queue waits for
            // its source. A track to play ends the wait, and so does another start. The tracks have a limit, for an
            // answer of the core that never comes; the source is asked for until it comes.
            val limit = SystemClock.elapsedRealtime() + HANDOFF_WAIT_MS
            // Handed over, or added with Play Next meanwhile.
            val queued = { queue.upNext.isNotEmpty() || queue.userQueue.isNotEmpty() }
            while (track === from && entry == entryBefore && !queued()) {
                val tracks = awaitingUpNext && SystemClock.elapsedRealtime() < limit
                val source = awaitingMixes && infinite == null
                if (!tracks && !source) break
                delay(100)
            }
            // A track picked during the wait owns playback now: its queue is not this one's to refill.
            if (track !== from || entry != entryBefore) return@launchOrJoin
            // Once the handoff wait ends and resumedBase is cleared, Repeat.All wraps the settled queue normally instead of stopping or pausing.
            if (!queued() && awaitingUpNext) resumedBase = null
            if (!queued()) infinite?.let { fetchMore(it) }
            if (!queued()) autoplay.await()
            // A track picked during the fetch owns playback now; a source replaced meanwhile had nothing more.
            if (track !== from || entry != entryBefore) return@launchOrJoin
            val finalAuto = pendingWait.auto
            // A Replay tapped during the fetch wins; that track's next end advances again.
            if (finalAuto && player.playbackState != Player.STATE_ENDED) {
                pendingWait.clear(coroutineContext.job)
                syncNext()
                return@launchOrJoin
            }
            pendingWait.clear(coroutineContext.job)
            when (postWaitAction(auto = finalAuto, hasNext = queued(), repeat = queue.repeat)) {
                PostWait.Advance -> advance(finalAuto, play = player.playWhenReady)
                PostWait.StopAtEnd -> stopAtEnd()
                // The skip found nothing; the player may hold a stale item, so the track is loaded again, paused.
                PostWait.RestartPaused -> from?.let { start(it, play = false) }
            }
        }
    }

    /** End of a finite queue: rewound and paused, and saved that way. Playing it again counts as a new listen. */
    private fun stopAtEnd() {
        cancelFetch()
        pendingWait.cancel()
        autoplay.drop()
        player.pause()
        player.seekToDefaultPosition()
        position = 0.0
        listen = null
        persist()
    }

    private fun refillIfNeeded() {
        val source = infinite ?: return
        // A handoff's own tracks come first: a refill before them would take their place.
        if (awaitingUpNext) return
        if (queue.needsRefill) scope.launch { fetchMore(source) }
    }

    /** What follows a handoff's resumed track may still come: its queue is the one playing, as the resume left it. */
    private val awaitingUpNext get() = resumedBase.let { it != null && queue.original === it }

    /** Appends a new endless batch, skipping tracks already queued; one fetch at a time. */
    private suspend fun fetchMore(source: Shuffle): Boolean {
        if (infinite !== source) return false
        refilling?.let { return awaitRefill(it) }
        val job = scope.async {
            // The fresh Shuffle starts on the pages the Discover pool came from, so batches can be all
            // already-queued tracks for a while; only an empty batch means the source is exhausted.
            do {
                val batch = try { source.nextBatch(10u) } catch (e: CancellationException) { throw e } catch (e: Exception) { return@async false }
                if (infinite !== source || batch.isEmpty()) return@async false
            } while (!queue.append(batch.filter { it.streamable }))
            changed()
            true
        }
        refilling = job
        try {
            return awaitRefill(job)
        } finally {
            if (refilling === job) refilling = null
        }
    }

    /** A refill cancelled by a new source found nothing more for this caller. */
    private suspend fun awaitRefill(refill: Deferred<Boolean>) = try {
        refill.await()
    } catch (e: CancellationException) {
        currentCoroutineContext().ensureActive()
        false
    }

    private fun radioPages(t: Track) = flow {
        trackRadio(t.id)?.use { pager ->
            var page = pager.nextPage()
            while (page != null) {
                emit(page.filter { it.streamable })
                page = pager.nextPage()
            }
        }
    }

    private fun replaceInfinite(source: Shuffle?) {
        val old = infinite
        infinite = source
        awaitingMixes = false
        val pending = refilling
        pending?.cancel()
        refilling = null
        // A cancelled fetch may still be inside the core; free the source once it returns.
        old?.let { scope.launch { pending?.join(); it.close() } }
    }

    private fun tick() {
        // The player keeps the previous track's item until the new stream URL arrives, or if fetching it failed.
        if (busy || player.currentMediaItem?.mediaId != track?.id) return
        val from = position
        position = player.currentPosition / 1000.0
        if (player.duration != C.TIME_UNSET && player.duration > 0) duration = player.duration / 1000.0
        listen?.let { if (it.heard(from, position, player.isPlaying)) scrobbler.scrobble(it) }
        if (player.isPlaying && saver.due) persist()
    }

    private fun cancelFetch() {
        request?.cancel()
        request = null
        fetching = false
        liveEngine.clearLoadPosition()
    }

    /** Plays the downloaded copy when there is one, unless [online]. */
    private fun start(t: Track, play: Boolean = true, resumeAt: Double = 0.0, online: Boolean = false) {
        val mine = ++entry
        cancelFetch()
        pendingWait.cancel()
        liveEngine.cancelLive()
        dropPreload()
        dropReplay()
        // Only the plan stops: a guest's kept fill goes on until the next plan says whether it still wants it.
        dropLiveCache()
        // Following a playing host: start only with a healthy buffer and on time, so nothing needs correcting after.
        val align = liveEngine.shouldAlign(play)
        val initialMs = (resumeAt * 1000).toLong()
        position = resumeAt
        liveEngine.loadingFrom(initialMs)
        duration = t.durationSecs.toDouble()
        fetching = true
        listen = newListen(t)
        // Stopped, not cleared: an empty player drops the media notification and with it the foreground service,
        // which can't be started again while the app is in the background.
        player.stop()
        error = null
        origin = Origin.NETWORK
        // Requested before the fetch so a pause tapped while the URL loads still holds after prepare().
        player.playWhenReady = play && !align
        liveEngine.prepareAlignment(align)
        persist()
        request = scope.launch {
            try {
                val src = source(t, online)
                if (!isActive || mine != entry) return@launch
                shownSound = src.sound
                origin = src.origin
                loudness.load(src, inAlbum())
                val preparedMs = if (liveEngine.aligning) {
                    liveEngine.prepareInitialAlignMs(t.durationSecs.toLong() * 1000L, src.origin != Origin.NETWORK)
                } else {
                    null
                }
                val startMs = preparedMs ?: liveEngine.loadResumeAtMs ?: initialMs
                player.setMediaItem(mediaItem(t, src), startMs)
                player.prepare()
                if (!isActive || mine != entry) return@launch
                if (request === coroutineContext.job) request = null
                fetching = false
                if (player.playbackState == Player.STATE_READY) liveEngine.clearLoadPosition()
                sessionPlayer.refresh()
                started(t)
                // Cleared by a pause tapped while the stream loaded.
                liveEngine.startAlignment()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (!isActive || mine != entry) return@launch
                if (request === coroutineContext.job) request = null
                fetching = false
                fail(friendlyMessage(e))
            }
        }
    }

    private fun fail(message: String) {
        liveEngine.cancelLive()
        liveEngine.clearLoadPosition()
        error = message
        player.playWhenReady = false
    }

    /** A preloaded track the player moved on to by itself: it becomes the current one without a new fetch. */
    private fun adopt(t: Track, src: Source) {
        preloading = null
        preloaded = null
        player.removeMediaItem(0)
        val next = queue.advance(manual = false)
        // Preloading follows every queue change, so this is the track it fetched.
        if (next?.id != t.id) return next?.let { start(it) } ?: stopAtEnd()
        began(t, src)
    }

    /** The preloaded item became the current one. */
    private fun began(t: Track, src: Source) {
        pendingWait.cancel()
        dropReplay()
        entry++
        position = 0.0
        duration = t.durationSecs.toDouble()
        shownSound = src.sound
        origin = src.origin
        loudness.load(src, inAlbum())
        listen = newListen(t)
        persist()
        started(t)
    }

    private fun newListen(t: Track) = Listen(t, System.currentTimeMillis() / 1000)

    /** iOS afterStart. */
    private fun started(t: Track) {
        scrobbler.nowPlaying(t)
        refillIfNeeded()
        syncNext()
        syncLiveCache()
    }

    /** After a queue edit. */
    private fun changed() {
        persist()
        syncNext()
    }

    private fun syncNext() {
        autoplay.sync()
        syncPreload()
    }

    /** Keeps the next track's stream queued behind the playing one, so a natural end flows straight into it (iOS
     * preloadNext). Idempotent: called after anything that may change what plays next. */
    private fun syncPreload() {
        // A guest plays only what the host announces, so an item behind the current one would advance on its own.
        val waiting = awaitingUpNext && queue.upNext.isEmpty() && queue.userQueue.isEmpty()
        val next = queue.preloadable?.takeIf { prefs.preloadNext && !liveEngine.liveFollowing && !busy && !waiting && player.currentMediaItem?.mediaId == track?.id }
        if (next != null && next.id == preloading?.id) return
        dropPreload()
        if (next == null) return syncReplay()
        // The next track's fill comes first: the replay waits for it and starts again once it is settled.
        dropReplay()
        preloading = next
        preload = scope.launch {
            val src = try {
                nextSource(next)
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                // The next sync tries this track again.
                if (isActive) {
                    preloading = null
                    syncReplay()
                }
                return@launch
            }
            // Dropped while the stream call returned: the player no longer expects this item.
            if (!isActive) return@launch
            val item = mediaItem(next, src)
            player.addMediaItem(item)
            preloaded = Preloaded(item, src)
            syncReplay()
        }
    }

    /** The fill replaces the stream's preload, so on a poor network the next track starts from disk without being
     * downloaded twice. */
    private suspend fun nextSource(next: Track): Source {
        // A lookup protects the files of the last two tracks looked up: the playing one first, as it may have been
        // the preload a moment ago, then the next.
        track?.let { AudioCache.lookup(it.id, prefs.streamRequest) }
        local(next)?.let { return it }
        if (AudioCache.on) fills.inTime(next, preload = true) { fills.filling != null }?.let { return cachedSource(it) }
        return streamed(next)
    }

    /** Fills a current track that streams cold, once the next one is settled. That downloads it a second time. */
    private fun syncReplay() {
        val t = track ?: return
        val nextPending = { preloading != null && preloaded == null }
        if (replay?.isActive == true || nextPending() || origin != Origin.NETWORK || !AudioCache.on || liveEngine.liveFollowing) return
        if (busy || player.currentMediaItem?.mediaId != t.id) return
        replay = scope.launch { fills.inTime(t, preload = false) { fills.filling != null || nextPending() } }
    }

    /** The host's upcoming tracks, pre-cached into [AudioCache] on disk without being queued in ExoPlayer. */
    fun setLiveCacheQueue(tracks: List<Track>) {
        if (tracks.map { it.id } == liveCacheQueue.map { it.id } && liveEngine.liveFollowing) return
        liveCacheQueue = tracks
        syncLiveCache()
    }

    fun refreshLiveCache() {
        if (liveEngine.liveFollowing && liveFill?.isActive != true) syncLiveCache()
    }

    /** Plans the guest's fills again: the current track to its end, then the next ones. A running fill the new plan
     * still wants goes on, as a cancel deletes its bytes. */
    private fun syncLiveCache() {
        dropLiveCache()
        if (!liveEngine.liveFollowing || !AudioCache.on) return fills.keepOnly(emptyList())
        val known = (listOfNotNull(track) + liveCacheQueue).associateBy { it.id }
        val targets = liveGuestFills(track?.id, liveCacheQueue.map { it.id }).mapNotNull { known[it] }
        fills.keepOnly(targets.map { it.id })
        if (targets.isEmpty()) return
        liveFill = scope.launch { fillLive(targets) }
    }

    /** Fills [targets] in order, each until it is on disk: a failed fill is tried again, and one stopped by a stalled
     * stream starts again once the stream has headroom. */
    private suspend fun fillLive(targets: List<Track>) {
        var i = 0
        var failures = 0
        while (i < targets.size && liveEngine.liveFollowing) {
            val t = targets[i]
            val cached = local(t) != null
            // A lookup protects the files of the last two tracks looked up: the playing one stays among them.
            track?.takeIf { it.id != t.id }?.let { AudioCache.lookup(it.id, prefs.streamRequest) }
            if (cached || fills.forGuest(t) != null) {
                i++
                failures = 0
                continue
            }
            if (!Connectivity.online) return
            // A stall cancelled it: it starts again once the stream has headroom.
            if (player.playbackState == Player.STATE_BUFFERING) continue
            if (++failures >= LIVE_FILL_TRIES) {
                i++
                failures = 0
            } else {
                delay(LIVE_FILL_RETRY_MS)
            }
        }
    }

    /** Plays the current track from its whole cached copy, if there is one, aligned to the host again. */
    private fun resumeFromCache() {
        val t = track ?: return
        val mine = entry
        scope.launch {
            // A pause during the disk lookup wins.
            if (local(t) == null || mine != entry || origin != Origin.NETWORK || !player.playWhenReady) return@launch
            Log.i("SDAT/audio-cache", "stream of ${t.id} stalled; going on from its cached copy")
            restart(t, liveEngine.livePositionMs / 1000.0, play = true)
        }
    }

    private fun dropLiveCache() {
        liveFill?.cancel()
        liveFill = null
    }

    private fun dropReplay() {
        replay?.cancel()
        replay = null
    }

    private suspend fun source(t: Track, online: Boolean = false): Source = (if (online) null else local(t)) ?: streamed(t)

    private suspend fun local(t: Track): Source? {
        Downloads.localStream(t.id)?.let { return Source(Uri.fromFile(it.playlist).toString(), Sound.Stereo(it.quality), Origin.DOWNLOADED, it.trackGain, it.albumGain) }
        return AudioCache.lookup(t.id, prefs.streamRequest)?.let(::cachedSource)
    }

    private suspend fun streamed(t: Track): Source {
        val s = stream(t.id, prefs.streamRequest)
        return Source(s.url, s.sound, Origin.NETWORK, s.trackGain, s.albumGain)
    }

    private fun dropPreload() {
        preload?.cancel()
        preload = null
        preloading = null
        preloaded = null
        if (player.mediaItemCount > 1) player.removeMediaItems(1, player.mediaItemCount)
    }

    /** The queue is Discover's endless shuffle, also before its source is attached. */
    val endless get() = infinite != null || awaitingMixes

    private fun persist() {
        sessionPlayer.refresh()
        if (restoring) return
        saver.save(queue, endless, position)
        onChange?.invoke()
        onLiveHostChange?.invoke()
    }

    /** Called with every save: track, queue, repeat, play, pause and seek changes, and every few seconds while
     * playing. */
    var onChange: (() -> Unit)? = null

    /** Listen Together host hook for immediate local play, pause, seek and track-change publishing. */
    var onLiveHostChange: (() -> Unit)? = null

    /** Another device's playback (Handoff), loaded like the queue saved at launch and played from [atMs].
     * [discover]: Discover's endless queue, which goes on with this device's own shuffle. */
    fun resume(current: Track, atMs: Long, repeat: Repeat, discover: Boolean) {
        // An arrival that plays here is newer than a Continue here still on its way.
        controls++
        val (saved, state) = resumed(current, maxOf(atMs, 0) / 1000.0, repeat, discover)
        queue.restore(saved, state)
        replaceInfinite(null)
        resumedBase = queue.original
        awaitingMixes = discover
        resumeInfinite(Discover.mixes)
        if (discover) fetchMixes()
        start(current, resumeAt = state.position)
    }

    /** The rest of a resumed queue (Handoff), after its track [after], while that resume's queue still is the one
     * playing. No [tracks]: nothing follows it, and a Discover queue goes on from its own source. */
    fun appendUpNext(after: String, tracks: List<Track>) {
        val base = resumedBase
        if (base == null || queue.original !== base || !upcomingApplies(after, track?.id, base.map { it.id })) return
        resumedBase = null
        if (tracks.isNotEmpty()) {
            queue.extend(tracks)
            changed()
        } else {
            syncNext()
        }
        refillIfNeeded()
    }

    /** After a failure or a controller's stop there is nothing prepared, so this starts the track again where it was;
     * a restored queue starts this way too. */
    fun toggle() {
        val t = track ?: return
        controls++
        if (liveEngine.dropLiveStart()) return
        liveEngine.clearSystemPause()
        val unprepared = error != null || !busy && player.playbackState == Player.STATE_IDLE
        when (tapAction(unprepared, player.playbackState == Player.STATE_ENDED, player.playWhenReady)) {
            Tap.Retry -> start(t, resumeAt = position)
            Tap.Replay -> {
                // The ended item plays again with no fetch; a refill still loading gives way to it.
                pendingWait.cancel()
                entry++
                listen = newListen(t)
                player.seekToDefaultPosition()
                player.play()
                syncNext()
            }
            Tap.Pause -> player.pause()
            Tap.Resume -> resumeCurrent()
        }
    }

    private fun resumeCurrent() {
        if (listen == null) track?.let {
            listen = newListen(it)
            if (!fetching) scrobbler.nowPlaying(it)
        }
        player.play()
        syncNext()
    }

    /** Stops playback, cancels pending loads and waits, and clears the queue (sign-out and Listen Together join). */
    fun stop() {
        restore.cancel()
        restoring = false
        pendingMixes = null
        entry++
        cancelFetch()
        pendingWait.cancel()
        resumedBase = null
        // Mixes and radio songs still on their way belong to the previous queue, not the next session.
        mixesJob?.cancel()
        mixesJob = null
        autoplay.drop()
        liveEngine.cancelLive()
        dropPreload()
        dropReplay()
        dropLiveCache()
        fills.keepOnly(emptyList())
        ticker?.cancel()
        ticker = null
        listen = null
        player.pause()
        player.stop()
        player.clearMediaItems()
        loudness.clearSource()
        position = 0.0
        duration = 0.0
        queue.clear()
        replaceInfinite(null)
        shownSound = null
        error = null
        origin = Origin.NETWORK
        buffering = false
        refetched = null
        liveEngine.syncPlaying()
        persist()
    }

    val livePublishedPositionMs get() = liveEngine.livePublishedPositionMs

    fun pause() {
        controls++
        if (!liveEngine.dropLiveStart()) player.pause()
    }

    private fun loadLiveTrack(track: Track, atMs: Long, playing: Boolean) {
        queue.play(listOf(track), 0, "Listen Together")
        replaceInfinite(null)
        start(track, playing, resumeAt = maxOf(atMs, 0) / 1000.0)
    }
}

private val systemPauses = setOf(Player.PLAY_WHEN_READY_CHANGE_REASON_AUDIO_BECOMING_NOISY, Player.PLAY_WHEN_READY_CHANGE_REASON_AUDIO_FOCUS_LOSS)

/** How long a queue that ran dry waits for the tracks a handoff still owes it. */
private const val HANDOFF_WAIT_MS = 20_000L

enum class Origin { NETWORK, CACHED, DOWNLOADED }

internal class Source(val uri: String, val sound: Sound, val origin: Origin, val trackGain: Gain?, val albumGain: Gain?)

private fun cachedSource(c: CachedTrack) =
    Source(Uri.fromFile(File(c.playlistPath)).toString(), c.sound, Origin.CACHED, c.trackGain, c.albumGain)

private class Preloaded(val item: MediaItem, val source: Source)

private val queueCommands = setOf(
    Player.COMMAND_SEEK_TO_NEXT,
    Player.COMMAND_SEEK_TO_NEXT_MEDIA_ITEM,
    Player.COMMAND_SEEK_TO_PREVIOUS,
    Player.COMMAND_SEEK_TO_PREVIOUS_MEDIA_ITEM,
)

private val unguardedSessionCommands = setOf(
    Player.COMMAND_SET_REPEAT_MODE,
    Player.COMMAND_SET_SHUFFLE_MODE,
    Player.COMMAND_SET_SPEED_AND_PITCH,
    Player.COMMAND_SET_MEDIA_ITEM,
    Player.COMMAND_CHANGE_MEDIA_ITEMS,
    Player.COMMAND_RELEASE,
)

/** What a controller may do with no track: read state and change the volume, which does not touch the queue. */
private val idleSessionCommands = setOf(
    Player.COMMAND_GET_CURRENT_MEDIA_ITEM,
    Player.COMMAND_GET_TIMELINE,
    Player.COMMAND_GET_METADATA,
    Player.COMMAND_GET_AUDIO_ATTRIBUTES,
    Player.COMMAND_GET_VOLUME,
    Player.COMMAND_GET_DEVICE_VOLUME,
    Player.COMMAND_GET_TEXT,
    Player.COMMAND_GET_TRACKS,
    Player.COMMAND_SET_VOLUME,
    Player.COMMAND_SET_DEVICE_VOLUME_WITH_FLAGS,
    Player.COMMAND_ADJUST_DEVICE_VOLUME_WITH_FLAGS,
)

internal fun sessionCommands(base: Set<Int>, hasTrack: Boolean, emptyTimeline: Boolean): Set<Int> {
    if (!hasTrack) return base intersect idleSessionCommands
    val allowed = base - unguardedSessionCommands
    return if (emptyTimeline) allowed + queueCommands + Player.COMMAND_SEEK_IN_CURRENT_MEDIA_ITEM else allowed + queueCommands
}

internal enum class Advance { Queue, Wait, Stop }

internal fun advanceAction(
    auto: Boolean,
    repeat: Repeat,
    hasNext: Boolean,
    canRefill: Boolean,
    awaitingMixes: Boolean,
    awaitingUpNext: Boolean,
): Advance = when {
    auto && repeat == Repeat.One -> Advance.Queue
    hasNext -> Advance.Queue
    awaitingUpNext -> Advance.Wait
    repeat == Repeat.All -> Advance.Queue
    canRefill || awaitingMixes -> Advance.Wait
    else -> Advance.Stop
}

internal class AdvanceWait {
    private var job: Job? = null
    var active by mutableStateOf(false)
        private set
    var auto = false
        private set

    /** Reuses an active wait (upgrading auto to manual on a skip) or starts a new one. */
    fun launchOrJoin(scope: CoroutineScope, auto: Boolean, block: suspend CoroutineScope.() -> Unit) {
        if (job?.isActive == true) {
            this.auto = this.auto && auto
            return
        }
        this.auto = auto
        val launched = scope.launch(start = CoroutineStart.LAZY) {
            try {
                block()
            } finally {
                clear(coroutineContext.job)
            }
        }
        job = launched
        active = true
        launched.invokeOnCompletion { clear(launched) }
        launched.start()
    }

    fun clear(current: Job) {
        if (job === current) {
            job = null
            active = false
        }
    }

    fun cancel() {
        val current = job
        job = null
        active = false
        current?.cancel()
    }
}

internal enum class PostWait { Advance, StopAtEnd, RestartPaused }

/** Once the handoff wait ends and resumedBase is cleared, Repeat.All wraps the settled queue normally instead of stopping or pausing. */
internal fun postWaitAction(auto: Boolean, hasNext: Boolean, repeat: Repeat): PostWait = when {
    hasNext || repeat == Repeat.All || (auto && repeat == Repeat.One) -> PostWait.Advance
    auto -> PostWait.StopAtEnd
    else -> PostWait.RestartPaused
}

// The core only hands out HLS manifests, and a download is indexed by a local one.
private fun mediaItem(t: Track, src: Source) =
    MediaItem.Builder().setMediaId(t.id).setUri(src.uri).setMimeType(MimeTypes.APPLICATION_M3U8).setMediaMetadata(metadata(t)).build()

@OptIn(UnstableApi::class)
internal fun SimpleBasePlayer.State.Builder.showUnloadedTrack(t: Track, position: Double, duration: Double) {
    // ExoPlayer keeps the old source to keep the foreground notification alive while the new URL loads.
    val item = SimpleBasePlayer.MediaItemData.Builder(t.id)
        .setMediaItem(MediaItem.Builder().setMediaId(t.id).setMediaMetadata(metadata(t)).build())
        .setDurationUs(if (duration > 0) (duration * 1_000_000).toLong() else C.TIME_UNSET)
        .setIsSeekable(true)
        .build()
    val positionMs = (position * 1000).toLong()
    setPlaylist(listOf(item))
        .setCurrentMediaItemIndex(0)
        .setContentPositionMs(positionMs)
        .setContentBufferedPositionMs(SimpleBasePlayer.PositionSupplier.getConstant(positionMs))
        .setTotalBufferedDurationMs(SimpleBasePlayer.PositionSupplier.ZERO)
        .clearPositionDiscontinuity()
}

private fun metadata(t: Track) = MediaMetadata.Builder()
    .setTitle(t.displayTitle)
    .setArtist(t.artistLine)
    .setAlbumTitle(t.album?.title)
    .setArtworkUri(
        Downloads.coverFile(t.album?.coverUrlLarge)?.let(Uri::fromFile)
            ?: Downloads.coverFile(t.album?.coverUrl)?.let(Uri::fromFile)
            ?: (t.album?.coverUrl ?: t.album?.coverUrlLarge)?.let { Uri.parse(com.nichokas.sdat.ui.CoverUrl.sized(it, 640)) },
    )
    .build()

internal fun clampSeek(secs: Double, duration: Double) = if (duration > 0) secs.coerceIn(0.0, duration) else maxOf(secs, 0.0)

internal enum class SeekMode { Ignore, Defer, Immediate, Restart }

/** [waiting] for more songs after the track: its ended item still is [loaded] and seeks in place, while a Next stopped
 * it, so it starts again from there. A stream still [fetching] only moves its start. */
internal fun seekMode(waiting: Boolean, fetching: Boolean, loaded: Boolean, liveFollowing: Boolean) = when {
    fetching -> if (liveFollowing) SeekMode.Ignore else SeekMode.Defer
    waiting && !loaded -> SeekMode.Restart
    else -> SeekMode.Immediate
}

/** A guest's failed fill is tried this often before it moves on to the next track. */
private const val LIVE_FILL_TRIES = 3
private const val LIVE_FILL_RETRY_MS = 5_000L

/** The tier the stream's formats deliver; [Stream.quality] only when it lists none. */
val Stream.actualQuality get() = when {
    "FLAC_HIRES" in formats -> Quality.HI_FI
    "FLAC" in formats -> Quality.CD
    formats.isEmpty() -> quality
    else -> Quality.AAC
}

/** What a stream or cached copy sounds like, as the player's badge shows it. */
sealed interface Sound {
    data object DolbyAtmos : Sound
    data class Stereo(val quality: Quality) : Sound
}

/** A Dolby Atmos mix lists `EAC3_JOC` alone, and its quality says AAC. */
private fun sound(formats: List<String>, stereo: Quality) = if ("EAC3_JOC" in formats) Sound.DolbyAtmos else Sound.Stereo(stereo)

val Stream.sound get() = sound(formats, actualQuality)
val CachedTrack.sound get() = sound(formats, quality)

val Sound.badgeText get() = when (this) {
    Sound.DolbyAtmos -> "Dolby Atmos"
    is Sound.Stereo -> when (quality) {
        Quality.HI_FI -> "Hi-Res Lossless"
        Quality.CD -> "CD Quality"
        Quality.AAC -> "AAC"
    }
}

internal fun progress(position: Double, duration: Double) = if (duration > 0) minOf(position / duration, 1.0) else 0.0

/** Like iOS: past 3 s, or on the first track, previous goes back to its start; otherwise to the track before. */
internal enum class Seek { Next, Previous, InCurrent, Ignore }

/** A controller's seek: the player holds only the current item and the preloaded one behind it, so moving to another
 * item goes through the queue. */
internal fun seekAction(command: Int, index: Int, current: Int) = when (command) {
    Player.COMMAND_SEEK_TO_NEXT, Player.COMMAND_SEEK_TO_NEXT_MEDIA_ITEM -> Seek.Next
    Player.COMMAND_SEEK_TO_PREVIOUS, Player.COMMAND_SEEK_TO_PREVIOUS_MEDIA_ITEM -> Seek.Previous
    else -> when (index) {
        current -> Seek.InCurrent
        current + 1 -> Seek.Next
        else -> Seek.Ignore
    }
}

internal enum class Tap { Retry, Replay, Pause, Resume }

/** Pauses on `playWhenReady`, not `isPlaying`, so a tap while buffering still pauses. */
internal fun tapAction(unprepared: Boolean, ended: Boolean, playWhenReady: Boolean) = when {
    unprepared -> Tap.Retry
    ended -> Tap.Replay
    playWhenReady -> Tap.Pause
    else -> Tap.Resume
}

/** A dead URL fails again within seconds, an expired one hours later. */
internal fun refetchDue(last: Pair<String, Long>?, trackId: String, now: Long) =
    last == null || last.first != trackId || now - last.second >= RETRY_WINDOW_MS

internal const val RETRY_WINDOW_MS = 60_000L
