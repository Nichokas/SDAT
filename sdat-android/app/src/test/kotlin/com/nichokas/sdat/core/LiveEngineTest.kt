package com.nichokas.sdat.core

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.tonearm_ffi.Track

class LiveEngineTest {
    @Test fun guestParksAtTheHostPositionIfTheHostPausesBeforeAlignment() = runBlocking {
        val port = TestPort()
        val engine = LiveEngine(port, this) { 10L }
        engine.liveFollowing = true
        engine.liveTarget = { HostAt(4_000, true) }
        engine.prepareAlignment(engine.shouldAlign(true))
        engine.liveTarget = { HostAt(4_200, false) }

        engine.startAlignment()
        yield()

        assertEquals(4_200L, port.positionMs)
        assertFalse(port.requested)
        assertFalse(engine.aligning)
        assertEquals(10L, engine.liveSettledAt)
    }

    @Test fun aGuestStreamStalledForTwoSecondsMovesToTheCachedCopy() = runBlocking {
        var now = 0L
        val port = TestPort()
        val engine = LiveEngine(port, this) { now }
        engine.liveFollowing = true

        engine.resumeStalledFromCache()
        now = STALL_SWITCH_MS - 1
        engine.resumeStalledFromCache()
        assertEquals(0, port.cacheResumes)
        now = STALL_SWITCH_MS
        engine.resumeStalledFromCache()
        assertEquals(1, port.cacheResumes)

        // Audio that advances again starts the count over.
        port.advancing = true
        engine.resumeStalledFromCache()
        port.advancing = false
        now += 1
        engine.resumeStalledFromCache()
        now += STALL_SWITCH_MS - 1
        engine.resumeStalledFromCache()
        assertEquals(1, port.cacheResumes)

        // A rebuffer counts as loading but is the stall itself; a fetch of the stream is not.
        port.loading = true
        now += 1
        engine.resumeStalledFromCache()
        assertEquals(2, port.cacheResumes)
        port.fetching = true
        now += 10 * STALL_SWITCH_MS
        engine.resumeStalledFromCache()
        now += 10 * STALL_SWITCH_MS
        engine.resumeStalledFromCache()
        assertEquals(2, port.cacheResumes)
        port.fetching = false

        // A track already playing from disk has nothing to move to.
        port.isLocal = true
        now += 10 * STALL_SWITCH_MS
        engine.resumeStalledFromCache()
        now += 10 * STALL_SWITCH_MS
        engine.resumeStalledFromCache()
        assertEquals(2, port.cacheResumes)
    }

    @Test fun hostUsesTheRequestedPositionWhileTheNewItemLoads() = runBlocking {
        val port = TestPort()
        val engine = LiveEngine(port, this) { 0L }
        engine.loadingFrom(3_000)

        assertEquals(3_000L, engine.livePublishedPositionMs)
        assertFalse(engine.livePublishedPlaying)

        engine.clearLoadPosition()
        assertEquals(port.logicalPositionMs, engine.livePublishedPositionMs)
        assertTrue(engine.livePublishedPlaying)
    }

    @Test fun seekWhileLoadingMovesTheTargetWithoutRevivingASettledLoad() = runBlocking {
        val port = TestPort()
        val engine = LiveEngine(port, this) { 0L }
        engine.loadingFrom(10_000)

        engine.updateLoadPosition(42_000)
        assertEquals(42_000L, engine.loadResumeAtMs)
        assertEquals(42_000L, engine.livePublishedPositionMs)
        assertFalse(engine.livePublishedPlaying)

        engine.updateLoadPosition(0)
        assertEquals(0L, engine.loadResumeAtMs)
        assertEquals(0L, engine.livePublishedPositionMs)
        assertFalse(engine.livePublishedPlaying)

        engine.clearLoadPosition()
        assertNull(engine.loadResumeAtMs)
        assertTrue(engine.livePublishedPlaying)

        engine.updateLoadPosition(15_000)
        assertNull(engine.loadResumeAtMs)
        assertEquals(port.logicalPositionMs, engine.livePublishedPositionMs)
        assertTrue(engine.livePublishedPlaying)
    }

    @Test fun newLoadReplacesPreviousPendingLoadPosition() = runBlocking {
        val port = TestPort()
        val engine = LiveEngine(port, this) { 0L }
        engine.loadingFrom(0)
        engine.updateLoadPosition(42_000)
        assertEquals(42_000L, engine.loadResumeAtMs)

        engine.loadingFrom(5_000)
        assertEquals(5_000L, engine.loadResumeAtMs)
        assertEquals(5_000L, engine.livePublishedPositionMs)
    }

    @Test fun prepareLiveJoinStopsPlaybackCancelsInFlightWorkAndPreservesFollowing() = runBlocking {
        val port = TestPort()
        port.queue.play(listOf("local-1", "local-2"))
        port.currentId = port.queue.current
        port.fetching = true
        port.loading = true
        val gate = CompletableDeferred<Unit>()
        var loadCompleted = false
        val loadJob = launch {
            gate.await()
            loadCompleted = true
        }
        port.inFlightLoad = loadJob

        val engine = LiveEngine(port, this) { 10L }
        val target: () -> HostAt? = { HostAt(4_000, false) }
        engine.liveFollowing = true
        engine.liveTarget = target
        engine.loadingFrom(3_000)
        engine.prepareAlignment(true)
        engine.startAlignment()
        yield()
        assertEquals(10L, engine.liveSettledAt)

        port.setLogicalPlaying(false)
        val playingTarget: () -> HostAt? = { HostAt(3_000, true) }
        engine.liveTarget = playingTarget
        engine.liveResume()
        yield()
        assertTrue(engine.liveSeeking)
        assertTrue(engine.isPlaying)

        engine.prepareLiveJoin()
        gate.complete(Unit)
        yield()

        assertEquals(1, port.prepareLiveJoinCalls)
        assertTrue(loadJob.isCancelled)
        assertFalse(loadCompleted)
        assertTrue(engine.liveFollowing)
        assertSame(playingTarget, engine.liveTarget)
        assertFalse(engine.systemPaused)
        assertFalse(engine.aligning)
        assertFalse(engine.liveSeeking)
        assertNull(engine.liveSettledAt)
        assertFalse(engine.isPlaying)
        assertFalse(engine.loading)
        assertFalse(engine.liveHasItem)
        assertNull(engine.currentId)
        assertTrue(port.queue.tracks.isEmpty())
        assertFalse(port.requested)
        assertEquals(0L, engine.livePublishedPositionMs)
        assertFalse(engine.livePublishedPlaying)
    }

    @Test fun driftSeekIssuesOneSeekEvenIfItLandsWithinCoreTolerance() = runBlocking {
        val port = TestPort()
        port.advancing = true
        var hostMs = 50_000L
        val engine = LiveEngine(port, this) { 1_000L }
        engine.liveFollowing = true
        engine.liveTarget = {
            val cur = hostMs
            // Simulate a 1.5 s seek duration leaving guest 1.5 s behind host (inside 3 s core tolerance).
            hostMs += 1_500L
            HostAt(cur, true)
        }

        engine.liveSeek(50_000L)
        kotlinx.coroutines.delay(60)

        assertEquals(listOf(50_000L), port.seekCalls)
        assertFalse(engine.liveSeeking)
    }

    @Test fun liveSeekStopsWaitingWhenHostPauses() = runBlocking {
        val port = TestPort()
        port.advancing = false
        var playing = true
        val engine = LiveEngine(port, this) { 1_000L }
        engine.liveFollowing = true
        engine.liveTarget = { HostAt(40_000L, playing) }

        engine.liveSeek(40_000L)
        kotlinx.coroutines.delay(40)
        assertTrue(engine.liveSeeking)

        playing = false
        kotlinx.coroutines.delay(60)
        assertFalse(engine.liveSeeking)
    }

    @Test fun alignmentUsesShortLocalLeadAndClampsNearEof() = runBlocking {
        val port = TestPort()
        port.isLocal = true
        port.durationMs = 200_000L
        port.bufferedMs = 200_000L
        var hostMs = 10_000L
        val engine = LiveEngine(port, this) { 1_000L }
        engine.liveFollowing = true
        engine.liveTarget = { HostAt(hostMs, true) }

        val pre = engine.prepareInitialAlignMs(200_000L, isLocal = true)
        assertEquals(11_000L, pre)
        engine.prepareAlignment(true)
        hostMs = 11_000L
        engine.startAlignment()
        yield()

        // Prepared position was reused on attempt 0: no redundant seekEngine flush.
        assertTrue(port.seekCalls.isEmpty())
        assertTrue(port.requested)

        // Joining in the last 2 s of a track clamps to duration - 1 s.
        val nearEof = engine.prepareInitialAlignMs(200_000L, isLocal = false)
        assertEquals(11_000L + 3_000L, nearEof)
        hostMs = 198_500L
        assertEquals(199_000L, engine.prepareInitialAlignMs(200_000L, isLocal = false))
    }

    @Test fun alignmentAcceptsHealthyBufferWithinThreeSecondsLate() = runBlocking {
        val port = TestPort()
        port.isLocal = false
        port.durationMs = 200_000L
        port.bufferedMs = 100_000L
        var calls = 0
        val engine = LiveEngine(port, this) { 1_000L }
        engine.liveFollowing = true
        // First read sets startAt = 10_000 + 3_000 = 13_000; after healthy buffer finishes, host is at 15_000 (2 s late, inside 3 s).
        engine.liveTarget = {
            calls++
            HostAt(if (calls == 1) 10_000L else 15_000L, true)
        }

        engine.prepareAlignment(true)
        engine.startAlignment()
        yield()

        assertEquals(listOf(13_000L), port.seekCalls)
        assertTrue(port.requested)
    }

    private class TestPort : LivePlaybackPort {
        override var currentId: String? = "new"
        override var engineId: String? = "old"
        override var requested = true
        override var advancing = false
        private var playing = true
        override val logicalPlaying get() = playing
        override var loading = false
        override var fetching = false
        override val hasError = false
        override val suppressed = false
        override var idle = false
        override var ended = false
        override val ready = true
        override val failed = false
        override var positionMs = 12_000L
        override var logicalPositionMs = 2_000L
        override var durationMs = 180_000L
        override var bufferedMs = 20_000L
        override var isLocal = false
        var prepareLiveJoinCalls = 0
        var cacheResumes = 0
        val seekCalls = mutableListOf<Long>()
        var inFlightLoad: Job? = null
        val queue = PlayQueue<String> { it }

        override fun playEngine() { requested = true }
        override fun pauseEngine() { requested = false }
        override fun seekEngine(ms: Long) {
            seekCalls += ms
            positionMs = ms
        }
        override fun setLogicalPosition(ms: Long) { logicalPositionMs = ms }
        override fun setLogicalPlaying(playing: Boolean) { this.playing = playing }
        override fun requestPause() = pauseEngine()
        override fun seek(ms: Long) = seekEngine(ms)
        override fun toggle() { requested = !requested }
        override fun load(track: Track, atMs: Long, playing: Boolean) = Unit
        override fun followingChanged() = Unit
        override fun resumeFromCache() { cacheResumes++ }
        override fun prepareLiveJoin() {
            prepareLiveJoinCalls++
            inFlightLoad?.cancel()
            inFlightLoad = null
            requested = false
            fetching = false
            loading = false
            idle = true
            queue.clear()
            currentId = queue.current
            engineId = null
            positionMs = 0L
            logicalPositionMs = 0L
        }
    }
}
