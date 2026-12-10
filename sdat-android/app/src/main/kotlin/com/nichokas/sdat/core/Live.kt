package com.nichokas.sdat.core

import android.content.Context
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.os.SystemClock
import android.util.Log
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import uniffi.tonearm_ffi.FfiException
import uniffi.tonearm_ffi.LiveCommand
import uniffi.tonearm_ffi.LiveControlObserver
import uniffi.tonearm_ffi.LiveDiagnostics
import uniffi.tonearm_ffi.LiveGuest
import uniffi.tonearm_ffi.LiveGuestInfo
import uniffi.tonearm_ffi.LiveGuestLink
import uniffi.tonearm_ffi.LiveHost
import uniffi.tonearm_ffi.LiveObserver
import uniffi.tonearm_ffi.LivePlayNextObserver
import uniffi.tonearm_ffi.LiveSendOutcome
import uniffi.tonearm_ffi.LiveTrackDuration
import uniffi.tonearm_ffi.LiveUpdate
import uniffi.tonearm_ffi.Track
import uniffi.tonearm_ffi.audioCacheHas
import uniffi.tonearm_ffi.liveIsInvite
import uniffi.tonearm_ffi.track
import uniffi.tonearm_ffi.tracksByIds

/** A guest's upcoming entry, keyed by the shared queue item id so the same song queued twice gets two rows. */
data class LiveRow(val id: String, val track: Track)

/**
 * Listen Together (iOS Live): one host plays, guests follow on their own TIDAL accounts. Protocol, clock sync and drift
 * decisions live in the Rust core; this drives [Playback].
 */
object Live {
    private val scope = MainScope()

    var mode by mutableStateOf<LiveMode>(LiveMode.Idle)
        private set
    var invite by mutableStateOf<String?>(null)
        private set
    var guests by mutableStateOf(emptyList<LiveGuestInfo>())
        private set
    var hostName by mutableStateOf("")
        private set
    private var reach by mutableStateOf(LiveReach())
    val reconnecting get() = reach.reconnecting
    /** Guest view of the host's queue. */
    var upNext by mutableStateOf(emptyList<LiveRow>())
    private var sharedUpcomingIds by mutableStateOf(emptyList<String>())
        private set
    /** Host: whether guests may play/pause, skip, add, reorder and remove songs (off by default). Guest: whether the host allows it. */
    var guestControl by mutableStateOf(false)
        private set
    var showSheet by mutableStateOf(false)
    var showScanner by mutableStateOf(false)

    private lateinit var player: Playback
    private lateinit var prefs: Preferences
    private lateinit var deviceName: () -> String
    private var connectivity: ConnectivityManager? = null
    private var netCallback: ConnectivityManager.NetworkCallback? = null

    /** Manual extra output delay in ms, persisted. */
    var extraLatencyMs: Int
        get() = prefs.liveExtraLatencyMs
        set(v) { prefs.liveExtraLatencyMs = v }

    private var host: LiveHost? = null
    private var guest: LiveGuest? = null
    private var publisher: HostPublisher? = null
    private var holdJob: Job? = null
    private var follower: GuestFollower? = null
    /** Cancelled on every teardown: ticks, guest loads and request queues of one session. */
    private var session: CoroutineScope? = null
    /** Bumped on every start, join and teardown; core callbacks carry the value they began with. */
    private var generation = 0
    private var upNextRefresh = 0
    private var upNextJob: Job? = null
    private var lastUpNextKey: List<String> = emptyList()
    private var inFlightUpNextKey: List<String>? = null
    private var upNextFailedAt = 0L
    private val cache = HashMap<String, Track>()

    /** Guest: queue requests waiting for room in the command budget. */
    private val outbox = ArrayDeque<Pair<List<String>, Boolean>>()
    private var outboxJob: Job? = null
    /** Host: accepted guest track ids, fetched one at a time in arrival order. */
    private val hostEnqueue = ArrayDeque<Pair<String, Boolean>>()
    private var hostEnqueueJob: Job? = null

    fun attach(context: Context, player: Playback, prefs: Preferences, deviceName: () -> String) {
        this.connectivity = context.getSystemService(ConnectivityManager::class.java)
        this.player = player
        this.prefs = prefs
        this.deviceName = deviceName
    }

    private fun watchNetwork() {
        val cm = connectivity ?: return
        if (netCallback != null) return
        val cb = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                scope.launch { onNetworkChanged() }
            }

            override fun onLinkPropertiesChanged(network: Network, linkProperties: LinkProperties) {
                scope.launch { onNetworkChanged() }
            }
        }
        try {
            cm.registerDefaultNetworkCallback(cb)
            netCallback = cb
        } catch (e: Exception) {
            Log.w(TAG, "network callback failed: $e")
        }
    }

    private fun unwatchNetwork() {
        val cb = netCallback ?: return
        netCallback = null
        try {
            connectivity?.unregisterNetworkCallback(cb)
        } catch (_: Exception) {
        }
    }

    private fun onNetworkChanged() {
        host?.networkChange()
        guest?.networkChange()
        follower?.onNetworkRestored()
        upNextFailedAt = 0L
        refreshUpNext()
        player.refreshLiveCache()
        resumeDeferredWork()
    }

    /** Back from the background: sockets the OS reclaimed while suspended are rebuilt now, not after a timeout. */
    fun onForeground() {
        host?.networkChange()
        guest?.networkChange()
    }

    internal fun resumeDeferredWork() {
        if (peerOffline) return
        if (hostEnqueue.isNotEmpty() && host?.guestControl() == true) pumpHostEnqueue()
    }

    val active get() = mode.active
    /** Reads [mode], so the UI follows it. */
    val isGuest get() = mode == LiveMode.Joining || mode == LiveMode.Joined
    /** The other side is out of reach (see [LiveReach.peerOffline]); independent of [guestControl]. */
    val peerOffline get() = reach.peerOffline(mode, Connectivity.online, guests.isNotEmpty())
    /** May not play/pause, skip, seek or add songs right now. */
    val playbackLocked get() = controlsLocked(isGuest, guestControl, peerOffline)
    /** Guest: may reorder and remove the shared queue's upcoming songs. */
    val canEditSharedQueue get() = mode == LiveMode.Joined && guestControl && guest?.hostSupportsQueueEdit() == true
    val canEditShownQueue get() = canEditSharedQueue && upNext.map { it.id } == sharedUpcomingIds

    /** True, with a notice, while the peer is out of reach: user controls wait until both devices reconnect. */
    fun refusesOffline(): Boolean {
        if (!peerOffline) return false
        Chrome.flash("Controls are paused until both devices reconnect")
        return true
    }

    // Lifecycle

    fun startHosting() {
        if (active) return
        mode = LiveMode.Starting
        val gen = ++generation
        scope.launch {
            try {
                val h = LiveHost.start(deviceName(), null, Bridge(gen))
                // Cancelled (or replaced) while the endpoint was coming up.
                if (gen != generation || mode != LiveMode.Starting) {
                    h.end()
                    h.close()
                    return@launch
                }
                host = h
                watchNetwork()
                guestControl = false
                h.setControlObserver(ControlBridge(gen))
                h.setPlayNextObserver(ControlBridge(gen))
                invite = h.inviteUrl()
                mode = LiveMode.Hosting
                publisher = HostPublisher(
                    h,
                    SystemClock::uptimeMillis,
                    pausePlayer = { if (player.playing) player.pause(); watchHold(gen) },
                    playPlayer = { if (!player.playing) player.toggle() },
                )
                player.onLiveHostChange = { hostTick() }
                every(500) { hostTick() }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (gen == generation) mode = LiveMode.Ended(friendlyMessage(e))
            }
        }
    }

    /** A scanned QR code or an opened `sdat://join/...` link. */
    fun open(text: String) {
        if (!liveIsInvite(text)) return
        showScanner = false
        showSheet = true
        if (active) leave()
        val gen = ++generation
        try {
            val g = LiveGuest.join(text, deviceName(), null, Bridge(gen))
            guest = g
            watchNetwork()
            g.setControlObserver(ControlBridge(gen))
            // The permission may have arrived before the observer was installed.
            guestControl = g.guestControl()
            mode = LiveMode.Joining
            // Only an accepted invitation clears an older system pause.
            player.liveEngine.clearSystemPause()
            val s = newSession()
            val f = GuestFollower(g, player.liveEngine, s, ::resolve, { extraLatencyMs.toLong() }, SystemClock::uptimeMillis) { Log.i(TAG, it) }
            follower = f
            player.liveEngine.liveFollowing = true
            player.liveEngine.liveTarget = f::hostPosition
            player.liveEngine.prepareLiveJoin()
            every(250) {
                if (mode == LiveMode.Joined) {
                    reportReady(g)
                    f.tick()
                }
            }
        } catch (_: FfiException) {
            mode = LiveMode.Ended("This invitation isn't valid.")
        }
    }

    fun leave() {
        host?.end()
        guest?.leave()
        finish(LiveMode.Idle)
    }

    /** Sign-out: guests must not stay connected to, or keep following, a signed-out account. */
    fun signOut() {
        leave()
        showSheet = false
        showScanner = false
        cache.clear()
    }

    fun dismissEnded() {
        if (mode is LiveMode.Ended) mode = LiveMode.Idle
    }

    /** Guest: the link to the host, for the sheet's Connection section. */
    fun connection(): LiveDiagnostics? = guest?.diagnostics()

    /** Host: each guest's link, for the sheet's Connection section. */
    fun guestLinks(): List<LiveGuestLink> = host?.guestLinks().orEmpty()

    private fun finish(m: LiveMode) {
        val wasHeld = publisher?.held == true
        generation++
        unwatchNetwork()
        session?.cancel()
        session = null
        host?.setControlObserver(null)
        host?.setPlayNextObserver(null)
        guest?.setControlObserver(null)
        host?.close()
        guest?.close()
        host = null
        guest = null
        player.onLiveHostChange = null
        // Ending while a new track waited for the guests: play it here.
        if (wasHeld && !player.playing) player.toggle()
        publisher = null
        follower = null
        guestControl = false
        outbox.clear()
        outboxJob = null
        upNextJob?.cancel()
        upNextJob = null
        lastUpNextKey = emptyList()
        inFlightUpNextKey = null
        upNextFailedAt = 0L
        hostEnqueue.clear()
        hostEnqueueJob = null
        player.setLiveCacheQueue(emptyList())
        player.liveEngine.liveEnded()
        invite = null
        guests = emptyList()
        upNext = emptyList()
        sharedUpcomingIds = emptyList()
        reach = LiveReach()
        mode = m
    }

    private fun newSession() = CoroutineScope(SupervisorJob() + Dispatchers.Main).also { session = it }

    private fun every(ms: Long, tick: () -> Unit) {
        (session ?: newSession()).launch {
            while (isActive) {
                tick()
                delay(ms)
            }
        }
    }

    private fun handle(u: LiveUpdate, gen: Int) {
        if (gen != generation || host == null && guest == null) return
        reach = reach.after(u)
        when (u) {
            is LiveUpdate.Guests -> guests = u.guests
            is LiveUpdate.Joined -> {
                hostName = u.hostName
                upNextFailedAt = 0L
                follower?.onNetworkRestored()
                refreshUpNext()
            }
            LiveUpdate.QueueChanged -> refreshUpNext()
            LiveUpdate.PlaybackChanged, LiveUpdate.Reconnecting, is LiveUpdate.PeersUnreachable -> {}
            is LiveUpdate.Ended -> return finish(mode.after(u))
        }
        mode = mode.after(u)
        if (u is LiveUpdate.PeersUnreachable || u is LiveUpdate.Guests) resumeDeferredWork()
        if (mode == LiveMode.Joined && (u is LiveUpdate.Joined || u == LiveUpdate.PlaybackChanged)) {
            if (u == LiveUpdate.PlaybackChanged) refreshUpNext()
            follower?.tick()
        }
    }

    // Guest playback control

    /** Host: lets guests play/pause, skip, add, reorder and remove songs. */
    fun allowGuestControl(allowed: Boolean) {
        val h = host ?: return
        h.setGuestControl(allowed)
        guestControl = h.guestControl()
        if (!guestControl) dropGuestEnqueues()
    }

    private fun controlChanged(allowed: Boolean, gen: Int) {
        if (gen != generation || guest == null) return
        guestControl = allowed
        if (!allowed) outbox.clear()
    }

    /** Host: applies an accepted guest command through the normal player path; the host tick publishes the result. */
    private fun guestCommand(cmd: LiveCommand, gen: Int) {
        if (gen != generation || host?.guestControl() != true) return
        if (cmd is LiveCommand.Enqueue) {
            // Queue requests defer inside hostEnqueue while peerOffline instead of being lost.
            cmd.trackIds.forEach { hostEnqueue.addLast(it to false) }
            pumpHostEnqueue()
            return
        }
        if (peerOffline) return
        when (cmd) {
            LiveCommand.Play -> {
                if (heldPlayPause(play = true)) return
                if (!player.playing) player.toggle()
                hostTick()
            }
            LiveCommand.Pause -> {
                if (heldPlayPause(play = false)) return
                if (player.playing) player.toggle()
                hostTick()
            }
            LiveCommand.Next -> {
                player.next()
                hostTick()
            }
            is LiveCommand.Seek -> {
                player.seek(maxOf(cmd.positionMs, 0) / 1000.0)
                hostTick()
            }
            is LiveCommand.Move, is LiveCommand.Remove -> guestQueueEdit(cmd)
            is LiveCommand.Enqueue -> {}
        }
    }

    /** Host: a guest's reorder or removal, by shared queue item id; dropped when the entry is gone or playing. */
    private fun guestQueueEdit(cmd: LiveCommand) {
        // Publish first so the ids match the player's queue now.
        hostTick()
        val p = publisher ?: return
        val ids = p.publishedItems ?: return
        if (player.track == null) return
        val user = player.userQueueSlice
        val upcoming = player.upcomingQueueSlice
        fun slice(s: QueueSection) = if (s == QueueSection.User) user else upcoming
        val applied = when (cmd) {
            is LiveCommand.Remove -> {
                val at = sharedSpot(ids, user.tracks.size, cmd.itemId) ?: return
                p.applyQueueEdit { player.removeQueueTrack(slice(at.section), at.index) }
            }
            is LiveCommand.Move -> {
                val m = sharedMove(ids, user.tracks.size, cmd.itemId, cmd.after) ?: return
                p.applyQueueEdit { player.moveQueueTrack(slice(m.from.section), m.from.index, m.to.section, m.to.index) }
            }
            else -> return
        }
        if (applied) hostTick(queueEdit = cmd)
    }

    /** Host: a guest's Play Next (accepted only while control is on; defers while peerOffline). */
    private fun guestPlayNext(ids: List<String>, gen: Int) {
        if (gen != generation || host?.guestControl() != true) return
        ids.forEach { hostEnqueue.addLast(it to true) }
        pumpHostEnqueue()
    }

    private fun dropGuestEnqueues() {
        hostEnqueue.clear()
        hostEnqueueJob?.cancel()
        hostEnqueueJob = null
    }

    private fun pumpHostEnqueue() {
        if (peerOffline || hostEnqueueJob != null) return
        val s = session ?: return
        hostEnqueueJob = s.launch {
            try {
                while (hostEnqueue.isNotEmpty()) {
                    if (peerOffline) break
                    val (id, next) = hostEnqueue.removeFirst()
                    val track = resolve(id)
                    if (peerOffline) {
                        hostEnqueue.addFirst(id to next)
                        break
                    }
                    val resolved = track ?: continue
                    val h = host?.takeIf { it.guestControl() } ?: continue
                    if (next) {
                        // Publish before asking (playback may have moved on) and after inserting, so the core's Play Next
                        // run matches the queue.
                        hostTick()
                        player.insertUpNext(resolved, h.playNextOffset(listOf(id)).toInt())
                        hostTick()
                    } else {
                        player.addToQueue(listOf(resolved))
                    }
                }
            } finally {
                hostEnqueueJob = null
            }
        }
    }

    /** True when Listen Together handled the action (sent to the host or refused); false: act locally. */
    private fun route(cmd: LiveCommand): Boolean = routed(cmd) != null

    /** [route]'s outcome; null when not a guest. */
    private fun routed(cmd: LiveCommand): LiveSendOutcome? {
        val g = guest ?: return null
        if (!guestControl) {
            refuse()
            return LiveSendOutcome.NOT_ALLOWED
        }
        val outcome = g.sendCommand(cmd)
        when (outcome) {
            LiveSendOutcome.SENT, LiveSendOutcome.INVALID -> {}
            LiveSendOutcome.UNREACHABLE -> Chrome.flash("Couldn't reach the host")
            LiveSendOutcome.NOT_ALLOWED -> refuse()
            LiveSendOutcome.BUSY -> Chrome.flash("Too many requests, try again in a moment")
        }
        return outcome
    }

    private fun refuse(): Boolean {
        Chrome.flash("The host controls playback")
        return true
    }

    private fun hostPlaying() = guest?.target(0)?.playing ?: false

    /** Play/pause from the UI or the media notification. */
    fun userToggle() {
        if (refusesOffline()) return
        // The held player shows paused: the button asks for play.
        if (heldPlayPause(play = true)) return
        val hostPlaying = hostPlaying()
        if (hostPlaying && resumeLocally()) return
        val handled = if (hostPlaying) route(LiveCommand.Pause) else requestPlay()
        if (!handled) player.toggle()
    }

    fun userPlay() {
        if (refusesOffline()) return
        if (heldPlayPause(play = true)) return
        if (hostPlaying() && resumeLocally()) return
        if (!requestPlay() && !player.playing) player.toggle()
    }

    fun userPause() {
        if (refusesOffline()) return
        if (heldPlayPause(play = false)) return
        if (!route(LiveCommand.Pause) && player.playing) player.toggle()
    }

    fun userNext() {
        if (refusesOffline()) return
        if (!route(LiveCommand.Next)) player.next()
    }

    /** An explicit play also lifts a local system pause, otherwise the guest would stay silent once the host resumes. */
    private fun requestPlay(): Boolean {
        if (!route(LiveCommand.Play)) return false
        if (guestControl && player.liveEngine.systemPaused) player.liveEngine.clearSystemPause()
        return true
    }

    /** Guest paused by the system while the host plays: "play" means resume here, not change the host. */
    private fun resumeLocally(): Boolean {
        if (guest == null || !player.liveEngine.systemPaused) return false
        player.liveEngine.clearSystemPause()
        return true
    }

    /** Guests with control ask the host, which moves everyone at once; false: seek locally. */
    fun userSeek(secs: Double): Boolean {
        if (refusesOffline()) return true
        val g = guest
        if (g != null && guestControl && !g.hostSupportsSeek()) {
            Chrome.flash("The host's app is too old to seek for everyone")
            return true
        }
        return route(LiveCommand.Seek((maxOf(secs, 0.0) * 1000).toLong()))
    }

    /** Previous track or a local play: guests always follow the host, and nobody changes playback while the peer is out of reach. */
    fun guestRefuses() = refusesOffline() || guest != null && refuse()

    /**
     * Guest: asks the host to move [rows]' entry [from] to [to] (indices in [rows], the shown upcoming entries). The
     * list updates when the host publishes its queue. True when sent.
     */
    fun userMoveShared(rows: List<LiveRow>, from: Int, to: Int): Boolean {
        if (refusesOffline() || !canEditShownQueue || rows != upNext || from !in rows.indices || to !in rows.indices || from == to) return false
        val after = when {
            to == 0 -> guest?.target(0)?.itemId
            from < to -> rows[to].id
            else -> rows[to - 1].id
        }
        return routed(LiveCommand.Move(rows[from].id, after)) == LiveSendOutcome.SENT
    }

    /** Guest: asks the host to take [row] out of the shared queue. */
    fun userRemoveShared(row: LiveRow): Boolean =
        !refusesOffline() && canEditShownQueue && row in upNext && routed(LiveCommand.Remove(row.id)) == LiveSendOutcome.SENT

    /** "Add to Queue": guests ask the host to append the songs; false: queue locally. */
    fun userEnqueue(tracks: List<Track>) = refusesOffline() || send(tracks, next = false, "Sent to the host's queue")

    /** "Play Next": guests ask the host; the host inserts after earlier Play Next songs. False: queue locally. */
    fun userPlayNext(tracks: List<Track>): Boolean {
        if (refusesOffline()) return true
        val h = host
        if (h != null) {
            // The host's own Play Next joins the same run as the guests', so neither jumps ahead of the other.
            for (t in tracks) {
                hostTick()
                player.insertUpNext(t, h.playNextOffset(listOf(t.id)).toInt())
            }
            hostTick()
            Chrome.flash("Playing next")
            return true
        }
        val supported = guest?.hostSupportsPlayNext() ?: false
        val flash = if (supported) "Sent to play next on the host" else "The host's app is too old for Play Next, added to the end of the queue"
        return send(tracks, supported, flash)
    }

    private fun send(tracks: List<Track>, next: Boolean, flash: String): Boolean {
        if (guest == null) return false
        if (!guestControl) return refuse()
        tracks.map { it.id }.chunked(MAX_ENQUEUE).forEach { outbox.addLast(it to next) }
        pumpOutbox()
        Chrome.flash(flash)
        return true
    }

    /** Sends queue requests in order; when the command budget refuses one it waits for room, an unreachable host gets about 10 s. */
    private fun pumpOutbox() {
        if (outboxJob != null) return
        val s = session ?: return
        outboxJob = s.launch {
            var failures = 0
            while (true) {
                val (ids, next) = outbox.firstOrNull() ?: break
                val g = guest?.takeIf { guestControl } ?: break
                // A dead zone does not use up the retries: the requests wait for the reconnect.
                if (peerOffline) {
                    delay(500)
                    continue
                }
                when (if (next) g.sendPlayNext(ids) else g.sendCommand(LiveCommand.Enqueue(ids))) {
                    LiveSendOutcome.SENT -> {
                        outbox.removeFirst()
                        failures = 0
                        continue
                    }
                    LiveSendOutcome.INVALID -> {
                        outbox.removeFirst()
                        continue
                    }
                    LiveSendOutcome.NOT_ALLOWED -> {
                        outbox.clear()
                        refuse()
                        break
                    }
                    LiveSendOutcome.BUSY -> {}
                    LiveSendOutcome.UNREACHABLE -> if (++failures >= OUTBOX_RETRIES) {
                        outbox.clear()
                        Chrome.flash("Couldn't reach the host")
                        break
                    }
                }
                delay(500)
            }
            outboxJob = null
        }
    }

    // Host

    /**
     * Host: playback paused from outside Listen Together (a handoff to another device) while a new track waited for
     * the guests: the wait ends without its automatic start.
     */
    fun endHoldPaused() {
        heldPlayPause(play = false)
    }

    /** Host: a play or pause while a new track waits for the guests (see [HostPublisher.heldPlayPause]). */
    private fun heldPlayPause(play: Boolean): Boolean {
        val p = publisher ?: return false
        if (!p.heldPlayPause(play)) return false
        if (!play) {
            // A real pause: a replacement track still loading (Next while held) would otherwise start on its own.
            if (player.playing) player.pause()
            hostTick()
        }
        return true
    }

    /** Host: polls a held new track until it may start (a few seconds at most). */
    private fun watchHold(gen: Int) {
        if (holdJob?.isActive == true) return
        holdJob = session?.launch {
            while (gen == generation && publisher?.pollHold() == false) delay(HostPublisher.HOLD_POLL_MS)
            if (gen == generation) hostTick()
        }
    }

    private fun hostTick(queueEdit: LiveCommand? = null) {
        val p = publisher ?: return
        val current = player.track
        val queue = listOfNotNull(current) + player.userQueue + player.upNext
        p.publish(current?.id, queue.map { it.id }, player.liveEngine.livePublishedPlaying, player.liveEngine.livePublishedPositionMs, queueEdit)
    }

    // Guest

    private suspend fun resolve(id: String): Track? {
        cache[id]?.let {
            recordDurations(listOf(it))
            return it
        }
        val t = try {
            track(id)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            return null
        }
        cache[id] = t
        recordDurations(listOf(t))
        return t
    }

    /** Tells the host which tracks can start right away (the loaded one and cached upcoming ones). */
    private fun reportReady(g: LiveGuest) {
        val e = player.liveEngine
        val loaded = e.currentId?.takeIf { e.liveHasItem && !e.loading }
        val request = prefs.streamRequest
        val cached = upNext.take(3).map { it.track.id }.filter { audioCacheHas(it, request) }
        g.setReadyTracks(listOfNotNull(loaded) + cached)
    }

    private fun recordDurations(tracks: List<Track>) {
        val g = guest ?: return
        val durations = tracks.mapNotNull { t ->
            val ms = t.durationSecs.toLong() * 1000L
            if (ms > 0) LiveTrackDuration(t.id, ms) else null
        }
        if (durations.isNotEmpty()) g.setTrackDurations(durations)
    }

    private fun refreshUpNext() {
        val g = guest ?: return
        // Entries after the one playing (by item id, so repeated tracks stay distinct).
        val entries = g.queue()
        val playing = g.target(0)?.itemId
        val start = entries.indexOfFirst { it.itemId == playing }.let { if (it < 0) 1 else it + 1 }
        val next = entries.drop(start).take(30)
        val key = next.map { it.itemId }
        sharedUpcomingIds = key
        if (key == inFlightUpNextKey) return
        if (inFlightUpNextKey == null && key == lastUpNextKey && upNext.map { it.id } == key) return
        val missing = next.map { it.trackId }.distinct().filter { it !in cache }
        val refresh = ++upNextRefresh
        upNextJob?.cancel()
        upNextJob = null
        inFlightUpNextKey = null
        if (missing.isEmpty()) {
            val rows = next.mapNotNull { e -> cache[e.trackId]?.let { LiveRow(e.itemId, it) } }
            lastUpNextKey = key
            upNextFailedAt = 0L
            recordDurations(rows.map { it.track })
            upNext = rows
            player.setLiveCacheQueue(rows.map { it.track })
            return
        }
        val nowMs = SystemClock.uptimeMillis()
        if (upNextFailedAt > 0L && nowMs - upNextFailedAt < UP_NEXT_RETRY_MS) return
        inFlightUpNextKey = key
        upNextJob = session?.launch {
            var fetchFailed = false
            try {
                try {
                    tracksByIds(missing).forEach { cache[it.id] = it }
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    fetchFailed = true
                }
                if (refresh != upNextRefresh) return@launch
                val rows = next.mapNotNull { e -> cache[e.trackId]?.let { LiveRow(e.itemId, it) } }
                val complete = !fetchFailed && rows.size == next.size
                if (complete) {
                    lastUpNextKey = key
                    upNextFailedAt = 0L
                } else {
                    upNextFailedAt = SystemClock.uptimeMillis()
                }
                recordDurations(rows.map { it.track })
                upNext = rows
                player.setLiveCacheQueue(rows.map { it.track })
            } finally {
                if (refresh == upNextRefresh) inFlightUpNextKey = null
            }
        }
    }

    /** Core callbacks arrive on core threads; hop to the main thread. */
    private class Bridge(private val gen: Int) : LiveObserver {
        override fun onUpdate(update: LiveUpdate) {
            scope.launch { handle(update, gen) }
        }
    }

    private class ControlBridge(private val gen: Int) : LiveControlObserver, LivePlayNextObserver {
        override fun onControlChanged(allowed: Boolean) {
            scope.launch { controlChanged(allowed, gen) }
        }

        override fun onGuestCommand(peer: String, name: String, command: LiveCommand) {
            scope.launch { guestCommand(command, gen) }
        }

        override fun onGuestPlayNext(peer: String, name: String, trackIds: List<String>) {
            scope.launch { guestPlayNext(trackIds, gen) }
        }
    }

    private const val TAG = "live"
    private const val MAX_ENQUEUE = 50
    private const val OUTBOX_RETRIES = 20
    private const val UP_NEXT_RETRY_MS = 5_000L
}
