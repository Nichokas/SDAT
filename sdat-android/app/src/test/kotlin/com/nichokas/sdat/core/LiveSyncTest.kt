package com.nichokas.sdat.core

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.tonearm_ffi.AlbumRef
import uniffi.tonearm_ffi.FfiException
import uniffi.tonearm_ffi.LiveCommand
import uniffi.tonearm_ffi.LiveControlObserver
import uniffi.tonearm_ffi.LiveCorrection
import uniffi.tonearm_ffi.LiveDiagnostics
import uniffi.tonearm_ffi.LiveEnd
import uniffi.tonearm_ffi.LiveGuestInfo
import uniffi.tonearm_ffi.LiveGuestInterface
import uniffi.tonearm_ffi.LiveGuestLink
import uniffi.tonearm_ffi.LiveHostInterface
import uniffi.tonearm_ffi.LiveLinkState
import uniffi.tonearm_ffi.LivePath
import uniffi.tonearm_ffi.LivePlayNextObserver
import uniffi.tonearm_ffi.LiveQueueEntry
import uniffi.tonearm_ffi.LiveSendOutcome
import uniffi.tonearm_ffi.LiveTarget
import uniffi.tonearm_ffi.LiveTrackDuration
import uniffi.tonearm_ffi.LiveUpdate
import uniffi.tonearm_ffi.Track

private fun track(id: String) = Track(id, "Song $id", "", 200u, false, true, emptyList(), AlbumRef("x", "Album", null, null))

private class FakeHost : LiveHostInterface {
    override fun startHeldPlayback() = Unit
    val queues = mutableListOf<List<String>>()
    val queueEdits = mutableListOf<LiveCommand>()
    val anchors = mutableListOf<Anchor>()
    var failQueue = false
    var held = false

    data class Anchor(val itemId: String?, val trackId: String?, val positionMs: Long, val playing: Boolean, val hostReady: Boolean = true)

    override fun setQueue(trackIds: List<String>): List<String> {
        if (failQueue) throw FfiException.Network("down")
        queues += trackIds
        return trackIds.map { "item-$it" }
    }

    override fun setQueueAfterEdit(trackIds: List<String>, edit: LiveCommand): List<String> {
        queueEdits += edit
        return setQueue(trackIds)
    }

    override fun setPlayback(itemId: String?, trackId: String?, positionMs: Long, playing: Boolean, hostReady: Boolean) {
        anchors += Anchor(itemId, trackId, positionMs, playing, hostReady)
        // A pause ends the core's hold.
        if (!playing) held = false
    }

    override fun end() = Unit
    override fun networkChange() = Unit
    override fun guestControl() = false
    override fun guests() = emptyList<LiveGuestInfo>()
    override fun guestLinks() = emptyList<LiveGuestLink>()
    override fun peersUnreachable() = false
    override fun inviteUrl() = "sdat://join/x"
    override fun playNextOffset(trackIds: List<String>) = 0u
    override fun setControlObserver(observer: LiveControlObserver?) = Unit
    override fun setGuestControl(allowed: Boolean) = Unit
    override fun setPlayNextObserver(observer: LivePlayNextObserver?) = Unit
    override fun setQueueEntries(entries: List<LiveQueueEntry>) = Unit
    override fun playbackHeld() = held
}

private class FakeGuest : LiveGuestInterface {
    var target: LiveTarget? = null
    var answer: LiveCorrection = LiveCorrection.None
    var reportedTarget: LiveTarget? = null
        private set
    val targetLatencies = mutableListOf<Long>()
    val measured = mutableListOf<Pair<Long, Long>>()

    override fun target(latencyMs: Long): LiveTarget? {
        targetLatencies += latencyMs
        return target
    }

    override fun correction(latencyMs: Long, actualMs: Long): LiveCorrection {
        measured += latencyMs to actualMs
        return answer
    }

    override fun diagnostics() = LiveDiagnostics(LivePath.DIRECT, null, null, null, LiveLinkState.Connected, 0, 0u, null)
    override fun guestControl() = false
    override fun hostName() = "Host"
    override fun hostSupportsPlayNext() = true
    override fun hostSupportsSeek() = true
    override fun hostSupportsQueueEdit() = true
    override fun leave() = Unit
    override fun networkChange() = Unit
    override fun queue() = emptyList<LiveQueueEntry>()
    override fun queueTrackIds() = emptyList<String>()
    override fun setTrackDurations(durations: List<LiveTrackDuration>) = Unit
    override fun sendCommand(command: LiveCommand) = LiveSendOutcome.SENT
    override fun sendPlayNext(trackIds: List<String>) = LiveSendOutcome.SENT
    override fun setControlObserver(observer: LiveControlObserver?) = Unit
    override fun setSeekOnly(on: Boolean) = Unit
    override fun setReadyTarget(target: LiveTarget?, suspended: Boolean) { reportedTarget = target }
}

private class FakeFollower : LiveFollower {
    override var currentId: String? = "a"
    override var isPlaying = true
    override var loading = false
    override var liveHasItem = true
    override var liveReady = true
    override var liveEnded = false
    override var liveDurationMs = 200_000L
    override var liveSeeking = false
    override var liveAdvancing = true
    override var systemPaused = false
    override var liveSettledAt: Long? = null
    override var livePositionMs = 0L
    val calls = mutableListOf<String>()
    var stallChecks = 0

    override fun resumeStalledFromCache() { stallChecks++ }
    override fun livePlay(track: Track, atMs: Long, playing: Boolean) { calls += "play ${track.id} $atMs $playing" }
    override fun liveResume() { calls += "resume" }
    override fun liveSeek(ms: Long) { calls += "liveSeek $ms" }
    override fun pause() { calls += "pause" }
    override fun seekTo(ms: Long) { calls += "seekTo $ms" }
}

class HostPublisherTest {
    private val host = FakeHost()
    private var clock = 0L
    private val player = mutableListOf<String>()
    private val publisher = HostPublisher(host, { clock }, pausePlayer = { player += "pause" }, playPlayer = { player += "play" })

    private fun publish(atMs: Long, positionMs: Long, playing: Boolean = true, queue: List<String> = listOf("a", "b")) {
        clock = atMs
        publisher.publish(queue.firstOrNull(), queue, playing, positionMs)
    }

    @Test fun firstPublishSharesTheQueueAndAnchorsTheCurrentItem() {
        publish(0, 1_000)
        assertEquals(listOf(listOf("a", "b")), host.queues)
        assertEquals(listOf(FakeHost.Anchor("item-a", "a", 1_000, true)), host.anchors)
    }

    @Test fun steadyPlaybackSendsNoAnchorUntilTheFiveSecondRefresh() {
        publish(0, 0)
        publish(1_000, 1_000)
        publish(4_900, 4_950)
        assertEquals(1, host.anchors.size)
        publish(5_000, 5_000)
        assertEquals(2, host.anchors.size)
    }

    @Test fun aPauseOrAJumpIsSentAtOnce() {
        publish(0, 0)
        publish(500, 500, playing = false)
        publish(1_000, 30_000, playing = false)
        assertEquals(listOf(false, false), host.anchors.drop(1).map { it.playing })
        assertEquals(30_000L, host.anchors.last().positionMs)
    }

    @Test fun aHeldSeekPublishesEvenAtThePositionPlayingAudioWouldHaveReached() {
        host.held = true
        publish(0, 0)
        publish(400, 400, playing = false)

        assertEquals(listOf(0L, 400L), host.anchors.map { it.positionMs })
        assertTrue(host.anchors.all { it.playing })
    }

    @Test fun completingASeekPublishesHostReadinessAtTheSamePosition() {
        host.held = true
        publish(0, 0)
        clock = 400
        publisher.publish("a", listOf("a", "b"), false, 400, hostReady = false)
        clock = 500
        publisher.publish("a", listOf("a", "b"), false, 400)

        assertEquals(listOf(400L, 400L), host.anchors.takeLast(2).map { it.positionMs })
        assertEquals(listOf(false, true), host.anchors.takeLast(2).map { it.hostReady })
    }

    @Test fun aQueueChangeIsSharedWithAFreshAnchor() {
        publish(0, 0)
        publish(1_000, 1_000, queue = listOf("b", "c"))
        assertEquals(listOf("b", "c"), host.queues.last())
        assertEquals(FakeHost.Anchor("item-b", "b", 1_000, true), host.anchors.last())
    }

    @Test fun aGuestMoveOfIdenticalTracksIsPublished() {
        val queue = listOf("a", "b", "b")
        publish(0, 0, queue = queue)
        val edit = LiveCommand.Move("first-b", "second-b")
        publisher.publish("a", queue, true, 0, queueEdit = edit)
        assertEquals(listOf(edit), host.queueEdits)
        assertEquals(listOf(queue, queue), host.queues)
    }

    @Test fun aGuestEditIsPublishedBeforeAnyQueueSaveCallback() {
        val before = listOf("a", "b", "c", "d")
        val after = listOf("a", "c", "d", "b")
        publish(0, 0, queue = before)
        assertTrue(publisher.applyQueueEdit {
            publish(1_000, 1_000, queue = after)
            true
        })
        assertEquals(listOf(before), host.queues)

        val edit = LiveCommand.Move("item-b", "item-d")
        publisher.publish("a", after, true, 1_000, queueEdit = edit)
        assertEquals(listOf(before, after), host.queues)
        assertEquals(listOf(edit), host.queueEdits)
    }

    @Test fun nothingPlayingAnchorsNoItem() {
        publish(0, 0, playing = false, queue = emptyList())
        assertEquals(FakeHost.Anchor(null, null, 0, false), host.anchors.single())
    }

    @Test fun theSharedQueueIsCapped() {
        publish(0, 0, queue = (0 until 600).map { "t$it" })
        assertEquals(HostPublisher.MAX_SHARED, host.queues.single().size)
    }

    @Test fun aHeldTrackPausesThePlayerAndStartsWhenReleased() {
        publish(0, 0)
        host.held = true
        publish(1_000, 100, queue = listOf("b", "c"))
        assertEquals(listOf("pause"), player)
        // The paused player still reports that it means to play.
        publish(1_100, 150, playing = false, queue = listOf("b", "c"))
        assertTrue(host.anchors.last().playing)
        assertFalse(publisher.pollHold())
        host.held = false
        assertTrue(publisher.pollHold())
        assertEquals(listOf("pause", "play"), player)
        assertFalse(publisher.held)
    }

    @Test fun aTrackSkippedToWhileHeldStaysPausedToo() {
        publish(0, 0)
        host.held = true
        publish(1_000, 100, queue = listOf("b", "c"))
        // Next while held: the replacement track starts loading to play.
        publish(1_200, 0, playing = true, queue = listOf("c"))
        assertEquals(listOf("pause", "pause"), player)
        publish(1_300, 0, playing = false, queue = listOf("c"))
        assertEquals(listOf("pause", "pause"), player)
    }

    @Test fun aSkippedToTrackThatStartsInStepIsPausedToo() {
        publish(0, 0)
        host.held = true
        publish(1_000, 100, queue = listOf("b", "c"))
        publish(1_200, 0, playing = false, queue = listOf("c"))
        // It starts where the held anchor already puts it: no new anchor goes out.
        val sent = host.anchors.size
        publish(1_250, 0, playing = true, queue = listOf("c"))
        assertEquals(sent, host.anchors.size)
        assertEquals(listOf("pause", "pause"), player)
    }

    @Test fun aPauseWhileHeldEndsTheWait() {
        publish(0, 0)
        host.held = true
        publish(1_000, 100, queue = listOf("b", "c"))
        assertTrue(publisher.heldPlayPause(play = true))
        assertTrue(publisher.held)
        assertTrue(publisher.heldPlayPause(play = false))
        publish(1_100, 100, playing = false, queue = listOf("b", "c"))
        assertFalse(host.anchors.last().playing)
        assertFalse(host.held)
        assertTrue(publisher.pollHold())
        assertEquals("the user's pause is kept", listOf("pause"), player)
        assertFalse(publisher.heldPlayPause(play = true))
    }

    @Test fun aRefusedQueueIsSentAgainOnTheNextTick() {
        host.failQueue = true
        publish(0, 0)
        host.failQueue = false
        publish(500, 500)
        assertEquals(1, host.queues.size)
        assertEquals("item-a", host.anchors.last().itemId)
    }

    @Test fun publishedItemsFollowTheQueueOnlyWhileItWasSent() {
        publish(0, 0)
        assertEquals(listOf("item-a", "item-b"), publisher.publishedItems)
        host.failQueue = true
        publish(500, 500, queue = listOf("a", "b", "c"))
        assertNull(publisher.publishedItems)
        publish(1_000, 1_000)
        assertEquals(listOf("item-a", "item-b"), publisher.publishedItems)
    }
}

class SharedQueueEditTest {
    // Playing p, user queue u1 u2, up next n1 n2.
    private val ids = listOf("p", "u1", "u2", "n1", "n2")
    private fun user(i: Int) = QueueSpot(QueueSection.User, i)
    private fun upNext(i: Int) = QueueSpot(QueueSection.UpNext, i)
    private fun move(id: String, after: String?) = sharedMove(ids, 2, id, after)

    @Test fun spotsMapToTheirSection() {
        assertEquals(user(0), sharedSpot(ids, 2, "u1"))
        assertEquals(user(1), sharedSpot(ids, 2, "u2"))
        assertEquals(upNext(0), sharedSpot(ids, 2, "n1"))
        assertEquals(upNext(1), sharedSpot(ids, 2, "n2"))
        assertEquals(upNext(0), sharedSpot(listOf("p", "n1"), 0, "n1"))
    }

    @Test fun thePlayingEntryAndUnknownIdsAreDropped() {
        assertNull(sharedSpot(ids, 2, "p"))
        assertNull(sharedSpot(ids, 2, "gone"))
        assertNull(move("p", null))
        assertNull(move("gone", "u1"))
        assertNull(move("u1", "gone"))
    }

    @Test fun movesWithinASection() {
        assertEquals(SharedMove(user(1), user(0)), move("u2", "p"))
        assertEquals(SharedMove(user(1), user(0)), move("u2", null))
        assertEquals(SharedMove(upNext(0), upNext(1)), move("n1", "n2"))
    }

    @Test fun aMoveThatChangesNothingIsDropped() {
        assertNull(move("u1", "p"))
        assertNull(move("u2", "u1"))
        assertNull(move("n1", "u2"))
        assertNull(move("n2", "n2"))
    }

    @Test fun upToTheEndOfTheUserQueueLandsInIt() {
        assertEquals(SharedMove(upNext(0), user(0)), move("n1", "p"))
        assertEquals(SharedMove(upNext(1), user(1)), move("n2", "u1"))
        assertEquals(SharedMove(upNext(1), user(2)), move("n2", "u2"))
    }

    @Test fun pastTheUserQueueLandsInUpNext() {
        assertEquals(SharedMove(user(0), upNext(1)), move("u1", "n1"))
        assertEquals(SharedMove(user(1), upNext(2)), move("u2", "n2"))
    }

    @Test fun withoutAUserQueueTheFrontStartsOne() {
        val ids = listOf("p", "n1", "n2", "n3")
        assertEquals(SharedMove(upNext(2), user(0)), sharedMove(ids, 0, "n3", null))
        assertEquals(SharedMove(upNext(0), upNext(1)), sharedMove(ids, 0, "n1", "n2"))
        assertEquals(SharedMove(upNext(2), upNext(1)), sharedMove(ids, 0, "n3", "n1"))
    }
}

class GuestFollowerTest {
    private val guest = FakeGuest()
    private val player = FakeFollower()
    private var clock = 100_000L
    private var latency = 0L
    private val follower = GuestFollower(guest, player, CoroutineScope(Dispatchers.Unconfined), { track(it) }, { latency }, { clock }) {}

    private fun host(trackId: String? = "a", positionMs: Long = 60_000, playing: Boolean = true) {
        guest.target = LiveTarget("item", trackId, positionMs, playing, null)
    }

    @Test fun aSeekFromTheCoreIsTheOnlyCorrection() {
        host()
        player.livePositionMs = 50_000
        guest.answer = LiveCorrection.Seek(60_000)
        follower.tick()
        assertEquals(listOf("liveSeek 60000"), player.calls)
    }

    @Test fun aRateAnswerIsIgnored() {
        host()
        guest.answer = LiveCorrection.Rate(1.05)
        follower.tick()
        assertEquals(emptyList<String>(), player.calls)
    }

    @Test fun onlyTheManualDelayIsUsedAsLatency() {
        latency = 120
        host()
        player.livePositionMs = 59_000
        follower.tick()
        assertEquals(listOf(120L to 59_000L), guest.measured)
        assertTrue(guest.targetLatencies.all { it == 120L })
    }

    @Test fun noMeasurementWhileThePositionIsUntrustworthy() {
        host()
        player.liveAdvancing = false
        follower.tick()
        player.liveAdvancing = true
        player.liveSettledAt = clock - 1_000
        follower.tick()
        player.liveSettledAt = null
        player.loading = true
        follower.tick()
        player.loading = false
        player.liveSeeking = true
        follower.tick()
        assertEquals(emptyList<Pair<Long, Long>>(), guest.measured)
        player.liveSeeking = false
        follower.tick()
        assertEquals(1, guest.measured.size)
    }

    @Test fun aRebufferingStreamIsCheckedForACachedCopy() {
        host()
        player.liveAdvancing = false
        player.loading = true
        follower.tick()
        assertEquals(1, player.stallChecks)
        host(playing = false)
        follower.tick()
        assertEquals(1, player.stallChecks)
    }

    @Test fun aHostPausePausesAtTheHostPosition() {
        host(positionMs = 42_000, playing = false)
        follower.tick()
        assertEquals(listOf("pause", "seekTo 42000"), player.calls)
    }

    @Test fun aPausedGuestMovesOnlyWhenWellAwayFromTheHost() {
        player.isPlaying = false
        player.livePositionMs = 41_500
        host(positionMs = 42_000, playing = false)
        follower.tick()
        assertEquals(emptyList<String>(), player.calls)
        player.livePositionMs = 40_000
        follower.tick()
        assertEquals(listOf("seekTo 42000"), player.calls)
    }

    @Test fun aRepeatedTrackIsReadyOnlyAfterItIsPreparedAtTheNewPosition() {
        player.isPlaying = false
        player.livePositionMs = 42_000
        guest.target = LiveTarget("repeated-item", "a", 0, false, 1uL)
        follower.tick()
        assertNull(guest.reportedTarget)

        player.livePositionMs = 0
        player.liveReady = false
        follower.tick()
        assertNull(guest.reportedTarget)

        player.liveReady = true
        follower.tick()
        assertEquals(LiveTarget("repeated-item", "a", 0, false, 1uL), guest.reportedTarget)

        guest.target = LiveTarget("repeated-item", "a", 0, true, null)
        follower.tick()
        assertNull(guest.reportedTarget)
    }

    @Test fun aHeldSeekSmallerThanTheUsualToleranceStillPreparesTheNewPosition() {
        player.isPlaying = false
        player.livePositionMs = 0
        val target = LiveTarget("item", "a", 900, false, 2uL)
        guest.target = target
        follower.tick()
        assertEquals(listOf("seekTo 900"), player.calls)
        assertNull(guest.reportedTarget)

        player.livePositionMs = 900
        follower.tick()
        assertEquals(target, guest.reportedTarget)
    }

    @Test fun aHostResumeResumesHere() {
        player.isPlaying = false
        host()
        follower.tick()
        assertEquals(listOf("resume"), player.calls)
    }

    @Test fun aSystemPauseIsNotUndoneByTheHost() {
        player.isPlaying = false
        player.systemPaused = true
        host()
        follower.tick()
        assertEquals(emptyList<String>(), player.calls)
    }

    @Test fun aNewHostTrackStartsAtTheHostPosition() {
        host(trackId = "b", positionMs = 4_000)
        follower.tick()
        assertEquals(listOf("pause", "play b 4000 true"), player.calls)
    }

    @Test fun aNewHostTrackLoadsPausedWhileSystemPaused() {
        player.systemPaused = true
        host(trackId = "b", positionMs = 4_000)
        follower.tick()
        assertEquals(listOf("pause", "play b 4000 false"), player.calls)
    }

    @Test fun theSameTrackReloadsOnceOurCopyEnded() {
        player.liveHasItem = false
        host(positionMs = 0)
        follower.tick()
        assertEquals(listOf("play a 0 true"), player.calls)
    }

    @Test fun aLoadThatKeepsFailingIsRetriedOnlyEveryFewSeconds() {
        player.liveHasItem = false
        host(positionMs = 0)
        follower.tick()
        clock += 1_000
        follower.tick()
        assertEquals(1, player.calls.size)
        clock += GuestFollower.RELOAD_MS
        follower.tick()
        assertEquals(2, player.calls.size)
    }

    @Test fun switchingAwayFromAnotherTrackIsNotThrottled() {
        player.currentId = null
        player.isPlaying = false
        host(trackId = "a", positionMs = 10_000)
        follower.tick()
        assertEquals(listOf("play a 10000 true"), player.calls)
        player.calls.clear()
        // Another track took over the player within RELOAD_MS without going through livePlay.
        player.currentId = "b"
        player.isPlaying = true
        clock += 1_000
        host(trackId = "a", positionMs = 11_000)
        follower.tick()
        assertEquals(listOf("pause", "play a 11000 true"), player.calls)
    }

    @Test fun nothingPlayingAtTheHostPausesHere() {
        host(trackId = null)
        follower.tick()
        assertEquals(listOf("pause"), player.calls)
    }

    @Test fun aChangedManualDelayRealignsOnce() {
        host()
        player.livePositionMs = 60_000
        follower.tick()
        latency = 300
        follower.tick()
        assertEquals(listOf("liveSeek 60000"), player.calls)
        follower.tick()
        assertEquals(1, player.calls.size)
    }

    @Test fun hostPositionIsOnlyForTheTrackLoadedHere() {
        host(positionMs = 7_000)
        assertEquals(HostAt(7_000, true), follower.hostPosition())
        host(trackId = "b")
        assertNull(follower.hostPosition())
    }

    @Test fun endedCopyNearTrackEndWaitsInsteadOfReloading() {
        player.liveHasItem = false
        player.liveEnded = true
        player.liveDurationMs = 200_000L
        host(positionMs = 197_000)
        follower.tick()
        assertEquals(emptyList<String>(), player.calls)

        // Repeat-one resets host position to 0: reloads immediately.
        host(positionMs = 0)
        follower.tick()
        assertEquals(listOf("play a 0 true"), player.calls)

        // Short tracks (<= 5 s) must also reload immediately on repeat-one even within RELOAD_MS of loading.
        player.calls.clear()
        player.liveDurationMs = 4_000L
        clock += 4_000L
        host(positionMs = 3_500)
        follower.tick()
        assertEquals(emptyList<String>(), player.calls)
        host(positionMs = 0)
        follower.tick()
        assertEquals(listOf("play a 0 true"), player.calls)
    }

    @Test fun failedResolveBacksOffAndRecoversOnNetworkRestored() {
        var resolveCalls = 0
        var online = false
        val f = GuestFollower(guest, player, CoroutineScope(Dispatchers.Unconfined), {
            resolveCalls++
            if (online) track(it) else null
        }, { latency }, { clock }) {}

        host(trackId = "b", positionMs = 4_000)
        f.tick()
        assertEquals(1, resolveCalls)
        // Next tick within backoff must not hammer TIDAL.
        clock += 250
        f.tick()
        assertEquals(1, resolveCalls)

        // Network returns: backoff clears immediately.
        online = true
        f.onNetworkRestored()
        f.tick()
        assertEquals(2, resolveCalls)
        assertTrue(player.calls.contains("play b 4000 true"))
    }

    @Test fun hostPauseAppliesEvenWhileBuffering() {
        player.loading = true
        player.isPlaying = true
        host(positionMs = 30_000, playing = false)
        follower.tick()
        assertEquals(listOf("pause"), player.calls)
    }
}

class LiveModeTest {
    @Test fun joiningBecomesJoinedOnlyOnTheHostsWelcome() {
        assertEquals(LiveMode.Joined, LiveMode.Joining.after(LiveUpdate.Joined("Host")))
        assertEquals(LiveMode.Hosting, LiveMode.Hosting.after(LiveUpdate.Joined("Host")))
        assertEquals(LiveMode.Joining, LiveMode.Joining.after(LiveUpdate.Reconnecting))
    }

    @Test fun anEndExplainsWhy() {
        assertEquals(LiveMode.Ended("The host ended the session."), LiveMode.Joined.after(LiveUpdate.Ended(LiveEnd.HOST_ENDED)))
        assertEquals(LiveMode.Ended("This session is full."), LiveMode.Joining.after(LiveUpdate.Ended(LiveEnd.FULL)))
    }

    @Test fun onlyAnOpenSessionIsActive() {
        assertEquals(
            listOf(false, true, true, true, true, false),
            listOf(LiveMode.Idle, LiveMode.Starting, LiveMode.Hosting, LiveMode.Joining, LiveMode.Joined, LiveMode.Ended("x")).map { it.active },
        )
    }
}
