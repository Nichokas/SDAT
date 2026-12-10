package com.nichokas.sdat.core

import kotlin.math.abs
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import uniffi.tonearm_ffi.FfiException
import uniffi.tonearm_ffi.LiveCorrection
import uniffi.tonearm_ffi.LiveEnd
import uniffi.tonearm_ffi.LiveGuestInterface
import uniffi.tonearm_ffi.LiveCommand
import uniffi.tonearm_ffi.LiveHostInterface
import uniffi.tonearm_ffi.LivePath
import uniffi.tonearm_ffi.LiveTarget
import uniffi.tonearm_ffi.LiveUpdate
import uniffi.tonearm_ffi.Track

/** iOS Live.Mode. */
sealed interface LiveMode {
    data object Idle : LiveMode
    data object Starting : LiveMode
    data object Hosting : LiveMode
    data object Joining : LiveMode
    data object Joined : LiveMode
    data class Ended(val message: String) : LiveMode

    val active get() = this == Starting || this == Hosting || this == Joining || this == Joined
}

internal fun LiveMode.after(update: LiveUpdate): LiveMode = when (update) {
    is LiveUpdate.Joined -> if (this == LiveMode.Joining) LiveMode.Joined else this
    is LiveUpdate.Ended -> LiveMode.Ended(endMessage(update.reason))
    else -> this
}

/** What the core reports about reaching the other side. Guest control is not part of it: a drop never changes it. */
internal data class LiveReach(val reconnecting: Boolean = false, val peersUnreachable: Boolean = false) {
    fun after(update: LiveUpdate) = when (update) {
        is LiveUpdate.Joined, LiveUpdate.PlaybackChanged -> copy(reconnecting = false)
        LiveUpdate.Reconnecting -> copy(reconnecting = true)
        is LiveUpdate.PeersUnreachable -> copy(peersUnreachable = update.unreachable)
        else -> this
    }

    /**
     * The other side is out of reach, so user playback controls pause on both ends until it is back. Never outside a
     * session, and never for a host still waiting for its first guest.
     */
    fun peerOffline(mode: LiveMode, osOnline: Boolean, hasGuests: Boolean) = when (mode) {
        LiveMode.Joined -> reconnecting || !osOnline
        LiveMode.Hosting -> peersUnreachable || !osOnline && hasGuests
        else -> false
    }
}

/** Play/pause, skip, seek and queue changes are refused: the peer is out of reach, or the host keeps control. */
internal fun controlsLocked(isGuest: Boolean, guestControl: Boolean, peerOffline: Boolean) = peerOffline || isGuest && !guestControl

internal fun endMessage(reason: LiveEnd) = when (reason) {
    LiveEnd.HOST_ENDED -> "The host ended the session."
    LiveEnd.HOST_LOST -> "Lost connection to the host. The session ended."
    LiveEnd.UNREACHABLE -> "Couldn't reach the host. The session may have ended, or the invitation is out of date."
    LiveEnd.LEFT -> "You left the session."
    LiveEnd.BAD_INVITE -> "This invitation isn't valid."
    LiveEnd.INCOMPATIBLE -> "The host is using a different version of SDAT. Update both apps."
    LiveEnd.FULL -> "This session is full."
}

/** Where the host is for the track loaded here, manual delay included. */
data class HostAt(val ms: Long, val playing: Boolean)

/**
 * What a Listen Together guest needs from the player. There is deliberately no way to change the playback speed:
 * drift is only ever corrected with a seek.
 */
interface LiveFollower {
    val currentId: String?
    /** Playing, or about to: the requested state. */
    val isPlaying: Boolean
    val loading: Boolean
    /** False once the local copy of the track ended, so the host's next anchor reloads it even for the same song. */
    val liveHasItem: Boolean
    /** The current item is prepared and can play from its present position. */
    val liveReady: Boolean
    /** True when the local copy ended naturally (as opposed to never loaded or errored). */
    val liveEnded: Boolean get() = false
    /** Known duration (ms) of the current track, or <= 0 when unknown. */
    val liveDurationMs: Long get() = 0L
    /** A drift seek or a synchronized resume is running: the position is not trustworthy. */
    val liveSeeking: Boolean
    /** Audio really advances on a ready buffer: only then is the position worth measuring. */
    val liveAdvancing: Boolean
    /** Paused by the system (headphones unplugged, audio focus lost), not by the user. */
    val systemPaused: Boolean
    /** Uptime (ms) when the last start or drift seek finished. */
    val liveSettledAt: Long?
    /** What is heard now; the player already accounts for the audio output latency. */
    val livePositionMs: Long

    /** Plays the host's track at [atMs]; when [playing], starts in step with the host. */
    fun livePlay(track: Track, atMs: Long, playing: Boolean)
    fun liveResume()
    fun liveSeek(ms: Long)
    fun pause()
    fun seekTo(ms: Long)
    /** Called on every tick that follows a playing host: a stream that ran dry moves to a whole cached copy of its track. */
    fun resumeStalledFromCache() {}
}

/**
 * Host: publishes the shared queue and playback anchors (iOS hostTick, plus desktop's 5 s refresh). While a new track
 * waits for the guests to have it ready ([LiveHostInterface.playbackHeld]), it keeps the player paused with
 * [pausePlayer] and starts it with [playPlayer] once [pollHold] sees the wait over.
 */
internal class HostPublisher(
    private val host: LiveHostInterface,
    private val now: () -> Long,
    private val pausePlayer: () -> Unit = {},
    private val playPlayer: () -> Unit = {},
) {
    /** The player is paused only because a new track waits for the guests. */
    var held = false
        private set
    private var sentIds: List<String>? = null
    private var itemIds = emptyList<String>()
    /** Item ids of the last [publish]'s queue, in its order; null while that queue could not be sent. */
    var publishedItems: List<String>? = null
        private set
    private var sent: Anchor? = null

    private data class Anchor(val item: String?, val playing: Boolean, val ms: Long, val at: Long, val hostReady: Boolean)

    private var applyingQueueEdit = false

    /** The player saves synchronously during an edit. Publish once the edit is available. */
    fun applyQueueEdit(apply: () -> Boolean): Boolean {
        applyingQueueEdit = true
        return try {
            apply()
        } finally {
            applyingQueueEdit = false
        }
    }

    /** [queue]: the playing track first (when there is one), then everything queued after it. */
    fun publish(current: String?, queue: List<String>, playerPlaying: Boolean, positionMs: Long, queueEdit: LiveCommand? = null, hostReady: Boolean = true) {
        if (applyingQueueEdit) return
        // A held player still means to play.
        val playing = playerPlaying || held
        val ids = queue.take(MAX_SHARED)
        var force = false
        if (queueEdit != null || ids != sentIds) {
            try {
                itemIds = if (queueEdit == null) host.setQueue(ids) else host.setQueueAfterEdit(ids, queueEdit)
                sentIds = ids
                force = true
            } catch (_: FfiException) {
                // Sent again on the next tick.
            }
        }
        publishedItems = itemIds.takeIf { sentIds == ids }
        val item = if (current == null) null else itemIds.firstOrNull()
        val at = now()
        val s = sent
        if (!force && s != null && s.item == item && s.playing == playing && s.hostReady == hostReady && at - s.at < REFRESH_MS) {
            val expected = s.ms + if (playing && !held) at - s.at else 0
            val unchanged = if (held) positionMs == s.ms else abs(expected - positionMs) < JUMP_MS
            if (unchanged) return holdPlayer(playerPlaying)
        }
        host.setPlayback(item, current, positionMs, playing, hostReady)
        sent = Anchor(item, playing, positionMs, at, hostReady)
        holdPlayer(playerPlaying)
    }

    /** Pauses the player while the host holds its track: when the hold begins, and when a replacement track (Next
     * while held) starts playing, whether or not its anchor was resent. */
    private fun holdPlayer(playerPlaying: Boolean) {
        if (!host.playbackHeld() || held && !playerPlaying) return
        held = true
        pausePlayer()
    }

    /** Call often while [held]: starts the player once the host lets the new track start. True when no longer held. */
    fun pollHold(): Boolean {
        if (!held) return true
        if (host.playbackHeld()) return false
        held = false
        playPlayer()
        return true
    }

    /**
     * A play or pause asked while [held]. A pause ends the wait and keeps the player paused (publish again so the
     * guests pause too); a play is what the release does anyway. Returns whether it was handled here.
     */
    fun heldPlayPause(play: Boolean): Boolean {
        if (!held) return false
        if (!play) held = false
        return true
    }

    companion object {
        const val MAX_SHARED = 500
        const val REFRESH_MS = 5_000L
        /** Off by more than this from where the last anchor puts the host: it seeked or stalled. */
        const val JUMP_MS = 250L
        /** How often a held new track checks whether it may start. */
        const val HOLD_POLL_MS = 50L
    }
}

/** A place in the host's queues: [index] in the user queue or in up next. */
internal data class QueueSpot(val section: QueueSection, val index: Int)

internal data class SharedMove(val from: QueueSpot, val to: QueueSpot)

/**
 * Where shared-queue entry [itemId] sits in the host's queues. [ids]: the published item ids, the playing entry first,
 * then the user queue ([userCount] entries), then up next. Null when the entry is gone or playing.
 */
internal fun sharedSpot(ids: List<String>, userCount: Int, itemId: String): QueueSpot? {
    val i = ids.indexOf(itemId)
    if (i < 1) return null
    return if (i - 1 < userCount) QueueSpot(QueueSection.User, i - 1) else QueueSpot(QueueSection.UpNext, i - 1 - userCount)
}

/**
 * A guest's move of [itemId] to right after [after] (null or the playing entry: the front, never before the playing
 * entry), on the queue [sharedSpot] reads. It lands in the user queue when at or before its end, else in up next;
 * the destination index is counted with the entry already taken out. Null when either entry is gone, or nothing moves.
 */
internal fun sharedMove(ids: List<String>, userCount: Int, itemId: String, after: String?): SharedMove? {
    val from = sharedSpot(ids, userCount, itemId) ?: return null
    val gap = if (after == null) 0 else ids.indexOf(after).takeIf { it >= 0 } ?: return null
    val fromAt = ids.indexOf(itemId) - 1
    val at = if (fromAt < gap) gap - 1 else gap
    if (at == fromAt) return null
    val users = if (from.section == QueueSection.User) userCount - 1 else userCount
    val to = if (at <= users) QueueSpot(QueueSection.User, at) else QueueSpot(QueueSection.UpNext, at - users)
    return SharedMove(from, to)
}

/**
 * Guest: follows the host's track and position (iOS guestTick). The core decides drift corrections; this only seeks,
 * and only with the user's manual delay as latency: the player's position already is what is heard.
 */
internal class GuestFollower(
    private val guest: LiveGuestInterface,
    private val player: LiveFollower,
    private val scope: CoroutineScope,
    private val resolve: suspend (String) -> Track?,
    private val latencyMs: () -> Long,
    private val now: () -> Long,
    private val log: (String) -> Unit,
) {
    private var switching: String? = null
    /** Bumped per lookup: the host may go A, B, A while the first lookup of A is still running. */
    private var lookup = 0
    /** The last track handed to the player, and when: a load that keeps failing is retried only every [RELOAD_MS]. */
    private var loaded: Pair<String, Long>? = null
    /** A metadata lookup that failed (e.g. offline tunnel): backed off for [RESOLVE_RETRY_MS]. */
    private var failedResolve: Pair<String, Long>? = null
    /** Latency the playing position was last aligned with. */
    private var alignedLatencyMs: Long? = null
    // Uptime is never negative, so the first drift log is due at once; MIN_VALUE would overflow the subtraction.
    private var lastDriftLogAt = -10_000L
    private var lastDiagAt = Long.MIN_VALUE
    private var lastPath: LivePath? = null

    fun onNetworkRestored() {
        failedResolve = null
        // A stream that failed offline loads again now instead of after RELOAD_MS.
        loaded = null
    }

    fun tick() {
        logDiagnostics()
        val lat = latencyMs()
        val target = guest.target(lat)
        if (target != null) follow(target, lat)
        val ready = target?.takeIf {
            !it.playing && it.trackId != null && it.trackId == player.currentId && !player.isPlaying && player.liveReady &&
                abs(player.livePositionMs - it.positionMs) <= pausedSeekTolerance(it)
        }
        guest.setReadyTarget(target = ready, suspended = player.systemPaused)
    }

    private fun follow(t: LiveTarget, lat: Long) {
        val trackId = t.trackId ?: run {
            if (player.isPlaying) player.pause()
            return
        }
        // Reload also when our copy ended (host repeating the same song).
        if (player.currentId != trackId || !player.liveHasItem && !player.loading) {
            if (switching == trackId) return
            if (player.currentId == trackId) {
                // Our copy finished slightly ahead of the host within the drift tolerance: wait for the next track.
                val dur = player.liveDurationMs
                if (player.liveEnded) {
                    if (dur > 0 && t.positionMs > 0 && t.positionMs >= dur - minOf(END_GUARD_MS, dur / 2)) return
                } else {
                    loaded?.let { (id, time) -> if (id == trackId && now() - time < RELOAD_MS) return }
                }
            }
            // The guest must not keep playing a song the host left, also while (or if) the lookup fails.
            if (player.currentId != trackId && player.isPlaying) player.pause()
            failedResolve?.let { (id, time) -> if (id == trackId && now() - time < RESOLVE_RETRY_MS) return }
            switching = trackId
            val op = ++lookup
            scope.launch {
                try {
                    val track = resolve(trackId)
                    ensureActive()
                    if (op != lookup) return@launch
                    // Re-read: the host may have moved on while resolving.
                    val at = guest.target(latencyMs())?.takeIf { it.trackId == trackId } ?: return@launch
                    // A system pause also holds a new host track: it loads paused until the user or system resumes.
                    if (track != null) {
                        failedResolve = null
                        loaded = trackId to now()
                        player.livePlay(track, at.positionMs, at.playing && !player.systemPaused)
                    } else {
                        failedResolve = trackId to now()
                    }
                } finally {
                    // A stale lookup must not clear the marker of the newer one for the same track.
                    if (op == lookup) switching = null
                }
            }
            return
        }
        // The host came back to the loaded track: a lookup still running for another one is stale.
        if (switching != null) {
            switching = null
            lookup++
        }
        if (failedResolve?.first == trackId) failedResolve = null
        // Mid-seek or rebuffering the position is frozen: the error would look huge and cause seek after seek.
        // A host pause still applies right away so audio does not blurt when buffering finishes.
        // A stream that ran dry rebuffers, which counts as loading: it may move to a whole cached copy meanwhile.
        if (t.playing) player.resumeStalledFromCache()
        if (player.loading || player.liveSeeking) {
            if (!t.playing && player.isPlaying) player.pause()
            return
        }
        // Paused by the system: wait for the user or the system to resume instead of restarting on the speaker.
        if (t.playing && !player.isPlaying && player.systemPaused) return
        if (t.playing != player.isPlaying) {
            if (t.playing) {
                player.liveResume()
            } else {
                player.pause()
                player.seekTo(t.positionMs)
            }
            return
        }
        if (!t.playing) {
            if (abs(player.livePositionMs - t.positionMs) > pausedSeekTolerance(t)) player.seekTo(t.positionMs)
            return
        }
        if (!player.liveAdvancing) return
        val at = now()
        player.liveSettledAt?.let { if (at - it < SEEK_SETTLE_MS) return }
        val actual = player.livePositionMs
        // A change of the manual delay stays below the core's tolerance: realign once instead of never applying it.
        val previous = alignedLatencyMs
        if (previous == null) alignedLatencyMs = lat
        if (previous != null && abs(lat - previous) >= LATENCY_REALIGN_MS) {
            alignedLatencyMs = lat
            log("latency changed $previous->$lat ms, realigning")
            player.liveSeek(t.positionMs)
            return
        }
        if (at - lastDriftLogAt >= 10_000) {
            lastDriftLogAt = at
            log("drift errMs=${t.positionMs - actual}")
        }
        // The core ignores errors up to a few seconds, spaces its corrections and follows host seeks at once. A
        // Rate answer is never acted on.
        val seek = guest.correction(lat, actual) as? LiveCorrection.Seek ?: return
        log("drift seek errMs=${seek.positionMs - actual}")
        alignedLatencyMs = lat
        player.liveSeek(seek.positionMs)
    }

    private fun pausedSeekTolerance(target: LiveTarget) =
        if (target.preparationRevision == null) PAUSED_SEEK_MS else PREPARATION_SEEK_MS

    /** The host's position for the track loaded here, or null when it is on another track. */
    fun hostPosition(): HostAt? {
        val lat = latencyMs()
        val t = guest.target(lat) ?: return null
        if (t.trackId == null || t.trackId != player.currentId) return null
        // The player aligns to this answer (start, resume): it is the latency the position now matches.
        alignedLatencyMs = lat
        return HostAt(t.positionMs, t.playing)
    }

    /** Logs the network path when it changes and every 10 s, so a slow same-network session can be told from a relay. */
    private fun logDiagnostics() {
        val at = now()
        val d = guest.diagnostics()
        if (d.path == lastPath && at - lastDiagAt < 10_000) return
        lastPath = d.path
        lastDiagAt = at
        log("path=${d.path} pathRttMs=${d.pathRttMs} clockOffsetMs=${d.clockOffsetMs} clockRttMs=${d.clockRttMs} latencyMs=${latencyMs()}")
    }

    companion object {
        /** A paused guest further than this from the host is moved there (a paused seek is inaudible). */
        const val PAUSED_SEEK_MS = 1_000L
        const val PREPARATION_SEEK_MS = 50L
        /** Quiet time after a start or a drift seek before measuring again. */
        const val SEEK_SETTLE_MS = 3_000L
        /** Manual delay change that triggers one realigning seek; smaller ones are jitter. */
        const val LATENCY_REALIGN_MS = 300L
        /** Shorter than any song, so a host repeating one still reloads it as soon as our copy ends. */
        const val RELOAD_MS = 5_000L
        /** Backoff after a failed metadata lookup so offline stretches do not hammer TIDAL at 4 Hz. */
        const val RESOLVE_RETRY_MS = 5_000L
        /** Do not reload an ended copy while the host is still finishing the last seconds of the same song. */
        const val END_GUARD_MS = 5_000L
    }
}
