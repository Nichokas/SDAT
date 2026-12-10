package com.nichokas.sdat.core

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.math.abs
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import uniffi.tonearm_ffi.Track

internal interface LivePlaybackPort {
    val currentId: String?
    val engineId: String?
    val requested: Boolean
    val advancing: Boolean
    val logicalPlaying: Boolean
    val loading: Boolean
    val fetching: Boolean
    val hasError: Boolean
    val suppressed: Boolean
    val idle: Boolean
    val ended: Boolean
    val ready: Boolean
    val failed: Boolean
    val positionMs: Long
    val logicalPositionMs: Long
    val durationMs: Long
    val bufferedMs: Long
    val isLocal: Boolean

    fun playEngine()
    fun pauseEngine()
    fun seekEngine(ms: Long)
    fun setLogicalPosition(ms: Long)
    fun setLogicalPlaying(playing: Boolean)
    fun requestPause()
    fun seek(ms: Long)
    fun toggle()
    fun load(track: Track, atMs: Long, playing: Boolean)
    fun followingChanged()
    fun prepareLiveJoin()
    /** Plays the current track from its whole cached copy, if a fill put one there, aligned to the host. */
    fun resumeFromCache()
}

internal class LiveEngine(private val port: LivePlaybackPort, private val scope: CoroutineScope, private val uptime: () -> Long) : LiveFollower {
    var liveFollowing = false
        set(on) {
            field = on
            port.followingChanged()
        }
    var liveTarget: (() -> HostAt?)? = null
    override var liveSeeking = false
        private set
    override var liveSettledAt: Long? = null
        private set
    override var systemPaused = false
        private set
    var aligning by mutableStateOf(false)
        private set
    private var liveJob: Job? = null
    private var liveResumePending = false
    private var preparedAlignAtMs: Long? = null
    var loadResumeAtMs: Long? = null
        private set

    override val currentId get() = port.currentId
    override val isPlaying get() = port.logicalPlaying
    override val loading get() = port.loading
    override val livePositionMs get() = port.positionMs
    override val liveHasItem get() = !port.ended && (port.fetching || !port.idle)
    override val liveEnded get() = port.ended
    override val liveDurationMs get() = port.durationMs
    override val liveAdvancing get() = port.advancing
    override val liveReady get() = port.engineId == currentId && port.ready && !loading && !liveSeeking && !systemPaused && !port.suppressed
    val livePublishedPositionMs get() =
        loadResumeAtMs ?: if (port.engineId == currentId) port.positionMs else port.logicalPositionMs
    val livePublishedPlaying get() = isPlaying && !loading && !port.suppressed && loadResumeAtMs == null && !port.hasError

    override fun livePlay(track: Track, atMs: Long, playing: Boolean) = port.load(track, atMs, playing)

    private var stalledSince: Long? = null

    /** A stream that ran dry (a dead zone) for [STALL_SWITCH_MS] goes on from the whole cached copy of its track. */
    override fun resumeStalledFromCache() {
        val at = uptime()
        // A rebuffer counts as loading too, and it is the stall this is for: only a fetch or an alignment holds it.
        if (!liveFollowing || !isPlaying || port.fetching || aligning || liveSeeking || port.advancing || port.isLocal) {
            stalledSince = null
            return
        }
        val since = stalledSince
        if (since == null) {
            stalledSince = at
            return
        }
        if (at - since < STALL_SWITCH_MS) return
        // Asked again after another interval while no copy is there.
        stalledSince = at
        port.resumeFromCache()
    }
    override fun seekTo(ms: Long) = port.seek(ms)
    override fun pause() = port.requestPause()

    fun clearSystemPause() { systemPaused = false }

    fun prepareLiveJoin() {
        cancelLive()
        liveSettledAt = null
        loadResumeAtMs = null
        port.prepareLiveJoin()
        syncPlaying()
    }

    fun playRequestChanged(playWhenReady: Boolean, system: Boolean) {
        if (playWhenReady) systemPaused = false else if (system) systemPaused = true
    }

    fun shouldAlign(playing: Boolean) = liveFollowing && playing && liveTarget != null

    fun loadingFrom(atMs: Long) {
        liveSettledAt = null
        loadResumeAtMs = atMs
    }

    /** Moves an in-flight load's target position without reviving a settled one. */
    fun updateLoadPosition(atMs: Long) {
        if (loadResumeAtMs != null) loadResumeAtMs = atMs
    }

    fun clearLoadPosition() { loadResumeAtMs = null }

    fun prepareAlignment(on: Boolean) {
        aligning = on
        if (!on) preparedAlignAtMs = null
    }

    /** Computes the initial aligned start position before [Playback] prepares ExoPlayer so it does not fetch from 0:00 and flush. */
    fun prepareInitialAlignMs(durationMs: Long, isLocal: Boolean): Long? {
        val t = liveTarget?.invoke() ?: return null
        if (!t.playing) return null
        val lead = if (isLocal) LOCAL_JOIN_LEAD_MS else FAST_JOIN_LEAD_MS
        val startAt = clampStartAt(t.ms + lead, durationMs)
        preparedAlignAtMs = startAt
        return startAt
    }

    fun startAlignment() {
        if (!aligning) return
        liveJob = scope.launch {
            liveAlign()
            aligning = false
            liveSettledAt = uptime()
        }
    }

    fun dropLiveStart(): Boolean {
        if (!liveResumePending && !aligning) return false
        cancelLive()
        port.pauseEngine()
        syncPlaying()
        return true
    }

    fun syncPlaying() {
        port.setLogicalPlaying(port.requested && !port.ended || liveResumePending)
    }

    fun cancelLive() {
        liveJob?.cancel()
        liveJob = null
        liveSeeking = false
        liveResumePending = false
        preparedAlignAtMs = null
        aligning = false
    }

    fun liveEnded() {
        liveFollowing = false
        liveTarget = null
        val waiting = liveResumePending || aligning
        cancelLive()
        if (waiting) port.pauseEngine()
        syncPlaying()
    }

    /**
     * Large drift correction: one seek to where the host is, while playing. The destination is re-read when the seek
     * starts and the core's drift policy decides any later follow-up, avoiding audible double seeks.
     */
    override fun liveSeek(ms: Long) {
        if (liveSeeking || currentId == null) return
        liveSeeking = true
        liveJob = scope.launch {
            val dest = maxOf(liveTarget?.invoke()?.ms ?: ms, 0)
            port.seekEngine(dest)
            port.setLogicalPosition(dest)
            awaitPlaying()
            liveSeeking = false
            liveSettledAt = uptime()
        }
    }

    /** Waits until audio advances again after a seek, bounded so a stall or host pause cannot hold corrections. */
    private suspend fun awaitPlaying() {
        val deadline = uptime() + BUFFER_TIMEOUT_MS
        delay(20)
        while (!port.advancing && port.requested && liveTarget?.invoke()?.playing != false && uptime() < deadline) delay(20)
    }

    /**
     * The host resumed after a pause: start in step with it. Too far from it (more than the buffer kept while paused
     * covers) it joins like a fresh start instead: playing from the old spot would be the wrong part of the song.
     */
    override fun liveResume() {
        if (isPlaying) return
        val host = liveTarget?.invoke()
        val unprepared = port.hasError || port.idle || port.ended
        if (host == null || !host.playing || unprepared) {
            port.toggle()
            return
        }
        val far = abs(port.positionMs - host.ms) > RESUME_WINDOW_MS
        systemPaused = false
        liveResumePending = true
        liveSeeking = true
        syncPlaying()
        liveJob = scope.launch {
            if (far) liveAlign() else startInSync()
            liveSeeking = false
            liveResumePending = false
            liveSettledAt = uptime()
            syncPlaying()
        }
    }

    /**
     * Joins the host's playback without audible corrections: parks the item paused a little ahead of the host, waits
     * for a buffer there, then plays when the host reaches that point. Slower to join, but nothing needs correcting
     * right after. Leaves the player paused at the host position when the host pauses meanwhile.
     */
    private suspend fun liveAlign(): Boolean {
        val preSeeked = preparedAlignAtMs
        preparedAlignAtMs = null
        repeat(ALIGN_ATTEMPTS) attempt@{ idx ->
            port.pauseEngine()
            val t = liveTarget?.invoke() ?: return false
            if (!t.playing) {
                port.seekEngine(t.ms)
                return false
            }
            val leadMs = when {
                port.isLocal -> LOCAL_JOIN_LEAD_MS
                idx == 0 -> FAST_JOIN_LEAD_MS
                else -> SLOW_JOIN_LEAD_MS
            }
            val minBufferMs = when {
                port.isLocal -> LOCAL_MIN_BUFFER_MS
                idx == 0 -> FAST_MIN_BUFFER_MS
                else -> SLOW_MIN_BUFFER_MS
            }
            val duration = port.durationMs
            val startAt = if (idx == 0 && preSeeked != null && preSeeked >= t.ms - LATE_TOLERANCE_MS && preSeeked - t.ms <= leadMs + LATE_TOLERANCE_MS) {
                preSeeked
            } else {
                clampStartAt(t.ms + leadMs, duration).also { port.seekEngine(it) }
            }
            val healthy = awaitBuffer(startAt, minBufferMs)
            // The host stopped advancing (buffering) or jumped back: park again near its new position.
            val deadline = uptime() + leadMs + BUFFER_TIMEOUT_MS
            while (true) {
                val now = liveTarget?.invoke() ?: return false
                if (!now.playing || now.ms >= startAt) break
                if (uptime() > deadline || startAt - now.ms > leadMs + LATE_TOLERANCE_MS) return@attempt
                delay(minOf(50, startAt - now.ms))
            }
            val now = liveTarget?.invoke() ?: return false
            if (!now.playing) {
                port.seekEngine(now.ms)
                return false
            }
            val allowedLate = if (healthy) HEALTHY_LATE_TOLERANCE_MS else LATE_TOLERANCE_MS
            if (now.ms - startAt > allowedLate) return@attempt
            if (systemPaused) return false
            port.playEngine()
            return true
        }
        // Very slow network: start where the host is and let the player buffer.
        val t = liveTarget?.invoke() ?: return false
        port.seekEngine(clampStartAt(t.ms, port.durationMs))
        if (!t.playing || systemPaused) return false
        port.playEngine()
        return true
    }

    /** Plays once the host reaches the paused position; a host already past it is followed at once (within tolerance). */
    private suspend fun startInSync() {
        val host = liveTarget?.invoke() ?: return
        val startAt = uptime() + port.positionMs - host.ms
        while (true) {
            val now = liveTarget?.invoke()
            if (now == null || !now.playing || systemPaused) return
            val left = startAt - uptime()
            if (left <= 0) break
            delay(minOf(50, left))
        }
        port.playEngine()
    }

    /** Waits until [minBufferMs] is loaded after [fromMs] (or up to the end of the track), bounded. */
    private suspend fun awaitBuffer(fromMs: Long, minBufferMs: Long): Boolean {
        val deadline = uptime() + BUFFER_TIMEOUT_MS
        while (uptime() < deadline && !port.failed && !port.ended) {
            val duration = port.durationMs
            val need = if (duration > 0) minOf(minBufferMs, maxOf(duration - fromMs - 500, 0)) else minBufferMs
            if (port.ready && port.bufferedMs - fromMs >= need) return true
            delay(100)
        }
        return false
    }

    private fun clampStartAt(posMs: Long, durationMs: Long) =
        if (durationMs > 0) minOf(maxOf(posMs, 0), maxOf(durationMs - 1_000, 0)) else maxOf(posMs, 0)
}

/** Lead and buffer for local (downloaded / AudioCache) tracks. */
private const val LOCAL_JOIN_LEAD_MS = 1_000L
private const val LOCAL_MIN_BUFFER_MS = 1_000L
/** Initial network lead and buffer; escalates to [SLOW_JOIN_LEAD_MS] on retry if buffering ran late. */
private const val FAST_JOIN_LEAD_MS = 3_000L
private const val FAST_MIN_BUFFER_MS = 2_500L
private const val SLOW_JOIN_LEAD_MS = 8_000L
private const val SLOW_MIN_BUFFER_MS = 6_000L
private const val BUFFER_TIMEOUT_MS = 15_000L
/** Starting this much later than planned is fine; a healthy ready buffer tolerates up to the core's 3 s window. */
private const val LATE_TOLERANCE_MS = 1_000L
private const val HEALTHY_LATE_TOLERANCE_MS = 3_000L
private const val ALIGN_ATTEMPTS = 3
/** Largest guest-host gap a resume is synchronized over. */
private const val RESUME_WINDOW_MS = 3_000L
/** A guest stream stalled this long moves to the cached copy of its track. */
internal const val STALL_SWITCH_MS = 2_000L
