import os
import Observation
import UIKit

/// Listen Together: one host plays, guests follow on their own TIDAL accounts.
/// Protocol, clock sync and drift decisions live in the Rust core; this drives the Player.
@MainActor @Observable
final class Live {
    static let shared = Live()

    enum Mode: Equatable { case idle, starting, hosting, joining, joined, ended(String) }

    private(set) var mode: Mode = .idle
    private(set) var invite: String?
    private(set) var guests: [LiveGuestInfo] = []
    private(set) var hostName = ""
    private(set) var reconnecting = false
    /// Host: a guest that joined went silent or dropped without leaving, within the core's reconnect grace.
    private(set) var peersUnreachable = false
    /// Guest view of the host's queue (resolved lazily).
    private(set) var upNext: [LiveRow] = []
    private var sharedUpcomingIds: [String] = []
    /// Host: whether guests may play/pause, skip and add, reorder or remove songs (off by default).
    /// Guest: whether the host currently allows that.
    private(set) var guestControl = false
    var showSheet = false
    var showScanner = false
    /// Manual extra output delay, in ms. Stored (so views observe it) and persisted.
    var extraLatencyMs: Int = UserDefaults.standard.integer(forKey: "liveExtraLatencyMsV2") {
        didSet { UserDefaults.standard.set(extraLatencyMs, forKey: "liveExtraLatencyMsV2") }
    }

    private var host: LiveHost?
    private var guest: LiveGuest?
    private var loop: Task<Void, Never>?
    /// Bumped on every start, join and teardown. Async results and core callbacks
    /// carry the value they began with and are dropped once it is stale.
    private var generation = 0
    /// Bumped by every refreshUpNext(): only the newest refresh may publish.
    private var upNextRefresh = 0
    private var upNextTask: Task<Void, Never>?
    private var lastUpNextKey: [String] = []
    private var inFlightUpNextKey: [String]?
    private var upNextFailedAt: Date?
    private let player = Player.shared

    // host bookkeeping
    private var sentTrackIds: [String] = []
    private var itemIds: [String] = []
    private var sent: (item: String?, playing: Bool, pos: Double, at: TimeInterval, hostReady: Bool)?
    /// Host: the player is paused only because a new track waits for the
    /// guests to have it ready (see `holdForGuests`).
    private var held = false
    var playbackHeld: Bool { held }

    // guest bookkeeping
    private var cache: [String: Track] = [:]
    private var switching: String?
    private var lookup = 0
    private var loaded: (id: String, at: Date)?
    private var failedResolve: (id: String, at: Date)?
    private var lastPausedSeek: (id: String, ms: Int64, revision: UInt64?, ok: Bool, at: Date)?
    /// Guest: queue requests waiting for room in the command budget.
    private var outbox: [(ids: [String], next: Bool)] = []
    private var outboxFailures = 0
    private var outboxTask: Task<Void, Never>?

    // host: accepted guest track ids, fetched one at a time in arrival order
    private var hostEnqueue: [(epoch: Int, id: String, next: Bool)] = []
    private var hostEnqueueTask: Task<Void, Never>?
    /// Bumped when a session ends or control is turned off: requests (and the
    /// worker) from an older epoch are dropped, even mid-fetch.
    private var enqueueEpoch = 0

    var active: Bool { [.starting, .hosting, .joining, .joined].contains(mode) }

    private var deviceName: String { UIDevice.current.name }

    // MARK: lifecycle

    func startHosting() async {
        guard !active else { return }
        mode = .starting
        generation += 1
        let gen = generation
        do {
            let h = try await LiveHost.start(name: deviceName, relays: nil, observer: LiveBridge(generation: gen))
            // Cancelled (or replaced) while the endpoint was coming up.
            guard gen == generation, mode == .starting else { h.end(); return }
            host = h
            guestControl = false
            h.setControlObserver(observer: LiveControlBridge(generation: gen))
            h.setPlayNextObserver(observer: LiveControlBridge(generation: gen))
            invite = h.inviteUrl()
            mode = .hosting
            sentTrackIds = []; sent = nil
            run(every: 0.5) { $0.hostTick() }
        } catch {
            guard gen == generation else { return }
            mode = .ended(friendlyMessage(error))
        }
    }

    /// Handles a scanned QR or an opened `sdat://join/...` link.
    func open(_ text: String) {
        guard liveIsInvite(text: text) else { return }
        showScanner = false
        showSheet = true
        if active { leave() }
        generation += 1
        do {
            guest = try LiveGuest.join(invite: text, name: deviceName, relays: nil, observer: LiveBridge(generation: generation))
            guestControl = false
            guest?.setControlObserver(observer: LiveControlBridge(generation: generation))
            // The permission may have arrived before the observer was installed.
            guestControl = guest?.guestControl() ?? false
            mode = .joining
            // Only an accepted invitation clears an older system pause.
            player.liveEngine.clearSystemPause()
            switching = nil
            player.liveEngine.liveFollowing = true
            player.liveEngine.liveTarget = { [weak self] in self?.hostPosition() }
            player.liveEngine.prepareLiveJoin()
            run(every: 0.25) { $0.guestTick() }
        } catch {
            mode = .ended("This invitation isn't valid.")
        }
    }

    /// Back from the background: sockets the OS reclaimed while suspended are
    /// rebuilt now instead of after a timeout.
    func foregrounded() {
        host?.networkChange()
        guest?.networkChange()
    }

    func networkChanged() {
        host?.networkChange()
        guest?.networkChange()
        failedResolve = nil
        // A stream that failed offline loads again now instead of after `reloadInterval`.
        loaded = nil
        upNextFailedAt = nil
        refreshUpNext()
        resumeDeferredWork()
    }

    func resumeDeferredWork() {
        guard !peerOffline else { return }
        if !hostEnqueue.isEmpty, host?.guestControl() == true { pumpHostEnqueue() }
    }

    func notifyHostChange() {
        if mode == .hosting { hostTick() }
    }

    func leave() {
        host?.end()
        guest?.leave()
        finish(.idle)
    }

    func signOut() {
        leave()
        showScanner = false
        showSheet = false
    }

    func dismissEnded() { if case .ended = mode { mode = .idle } }

    /// Guest: the link to the host, for the sheet's Connection section.
    func connection() -> LiveDiagnostics? { guest?.diagnostics() }
    /// Host: each guest's link, for the sheet's Connection section.
    func guestLinks() -> [LiveGuestLink] { host?.guestLinks() ?? [] }

    private func finish(_ m: Mode) {
        generation += 1
        lastPath = nil; lastDiagAt = .distantPast; lastDriftLogAt = .distantPast; alignedLatencyMs = nil
        loop?.cancel(); loop = nil
        if held {
            held = false
            if !player.isPlaying { player.toggle() }
        }
        host?.setControlObserver(observer: nil)
        host?.setPlayNextObserver(observer: nil)
        guest?.setControlObserver(observer: nil)
        host = nil; guest = nil
        guestControl = false
        outbox = []; outboxFailures = 0; outboxTask?.cancel(); outboxTask = nil
        dropGuestEnqueues()
        upNextTask?.cancel(); upNextTask = nil
        lastUpNextKey = []
        sharedUpcomingIds = []
        inFlightUpNextKey = nil
        upNextFailedAt = nil
        switching = nil
        lookup &+= 1
        loaded = nil
        failedResolve = nil
        lastPausedSeek = nil
        player.liveEngine.liveEnded()
        player.setLiveCacheQueue([])
        invite = nil; guests = []; upNext = []; reconnecting = false; peersUnreachable = false
        mode = m
    }

    private func run(every secs: Double, _ tick: @escaping @MainActor (Live) -> Void) {
        loop?.cancel()
        loop = Task { [weak self] in
            while !Task.isCancelled {
                guard let self else { return }
                tick(self)
                try? await Task.sleep(for: .seconds(secs))
            }
        }
    }

    fileprivate func handle(_ u: LiveUpdate, generation gen: Int) {
        guard gen == generation, host != nil || guest != nil else { return }
        switch u {
        case .guests(let g):
            guests = g
            resumeDeferredWork()
        case .peersUnreachable(let unreachable):
            peersUnreachable = unreachable
            resumeDeferredWork()
        case .joined(let name):
            hostName = name; reconnecting = false; failedResolve = nil; loaded = nil; upNextFailedAt = nil
            if mode == .joining { mode = .joined }
            refreshUpNext()
            guestTick()
        case .queueChanged: refreshUpNext()
        case .playbackChanged:
            if reconnecting { reconnecting = false }
            if mode == .joined {
                refreshUpNext()
                guestTick()
            }
        case .reconnecting: reconnecting = true
        case .ended(let r): finish(.ended(Self.message(r)))
        }
    }

    private static func message(_ r: LiveEnd) -> String {
        switch r {
        case .hostEnded: "The host ended the session."
        case .hostLost: "Lost connection to the host. The session ended."
        case .unreachable: "Couldn't reach the host. The session may have ended, or the invitation is out of date."
        case .left: "You left the session."
        case .badInvite: "This invitation isn't valid."
        case .incompatible: "The host is using a different version of SDAT. Update both apps."
        case .full: "This session is full."
        }
    }

    // MARK: guest playback control

    var isGuest: Bool { guest != nil }

    /// The other side is out of reach, so user playback controls pause on both ends until it is
    /// back. Never outside a session, never for a host still waiting for its first guest, and
    /// independent of `guestControl`.
    var peerOffline: Bool {
        let online = Connectivity.shared.online
        return switch mode {
        case .joined: reconnecting || !online
        case .hosting: peersUnreachable || (!online && !guests.isEmpty)
        default: false
        }
    }

    /// May not play/pause, skip, seek or add songs right now.
    var playbackLocked: Bool { peerOffline || (guest != nil && !guestControl) }

    /// `true`, with a notice, while the peer is out of reach.
    func refusesOffline() -> Bool {
        guard peerOffline else { return false }
        Chrome.shared.flash("Controls are paused until both devices reconnect")
        return true
    }

    /// Host: lets guests play/pause, skip and add, reorder or remove songs.
    func setGuestControl(_ allowed: Bool) {
        guard let host else { return }
        host.setGuestControl(allowed: allowed)
        guestControl = host.guestControl()
        if !guestControl { dropGuestEnqueues() }
    }

    fileprivate func controlChanged(_ allowed: Bool, generation gen: Int) {
        guard gen == generation, guest != nil else { return }
        guestControl = allowed
        if !allowed { outbox = []; outboxFailures = 0 }
    }

    /// Host: applies an accepted guest command through the normal player path;
    /// the regular host tick then publishes the result to every guest.
    fileprivate func guestCommand(_ cmd: LiveCommand, generation gen: Int) {
        guard gen == generation, let host, host.guestControl() else { return }
        if case .enqueue(let ids) = cmd {
            // Queue requests defer inside hostEnqueue while peerOffline instead of being lost.
            hostEnqueue += ids.map { (enqueueEpoch, $0, false) }
            pumpHostEnqueue()
            return
        }
        guard !peerOffline else { return }
        switch cmd {
        case .play:
            if heldPlayPause(play: true) { return }
            if !player.isPlaying { player.toggle() }
            hostTick()
        case .pause:
            if heldPlayPause(play: false) { return }
            if player.isPlaying { player.toggle() }
            hostTick()
        case .next:
            player.next()
            hostTick()
        case .seek(let ms):
            player.seek(to: Double(max(ms, 0)) / 1000)
            hostTick()
        case .move(let itemId, let after):
            // Publish first so the ids match the player's queue as it is now.
            hostTick()
            if moveShared(itemId, after: after) { hostTick(queueEdit: cmd) }
        case .remove(let itemId):
            hostTick()
            guard let from = editableIndex(itemId) else { return }
            switch Self.slot(sharedIndex: from, userCount: player.userQueue.count) {
            case .user(let i): player.removeUserQueue(at: [i])
            case .upNext(let i): player.removeUpNext(at: [i])
            }
            hostTick(queueEdit: cmd)
        case .enqueue: break
        }
    }

    /// Where a shared-queue entry after the current one sits in the host's player.
    enum QueueSlot: Equatable { case user(Int), upNext(Int) }

    /// Host: maps an index of the shared list (current track first, then the
    /// user queue, then up next) past the current track to the player's queue.
    static func slot(sharedIndex i: Int, userCount: Int) -> QueueSlot {
        i - 1 < userCount ? .user(i - 1) : .upNext(i - 1 - userCount)
    }

    /// Host: where the entry at shared index `from` lands once moved right
    /// after shared index `after` (0: the current track), as an index of its
    /// section with the entry already taken out. Up to the end of the user
    /// queue it joins the user queue, past it up next.
    static func moveDestination(from: Int, after: Int, userCount: Int) -> QueueSlot {
        let position = after - (after > from ? 1 : 0)
        let users = userCount - (from - 1 < userCount ? 1 : 0)
        return position <= users ? .user(position) : .upNext(position - users)
    }

    /// Host: the shared index of a guest-editable entry: published, in step
    /// with the player, and not the current track.
    private func editableIndex(_ itemId: String) -> Int? {
        guard player.current != nil, player.index != nil, sharedTrackIds() == sentTrackIds,
              let i = itemIds.firstIndex(of: itemId), i > 0 else { return nil }
        return i
    }

    private func moveShared(_ itemId: String, after: String?) -> Bool {
        guard let from = editableIndex(itemId) else { return false }
        var to = 0
        if let after {
            guard let i = itemIds.firstIndex(of: after) else { return false }
            to = i
        }
        guard to != from else { return false }
        let users = player.userQueue.count
        switch (Self.slot(sharedIndex: from, userCount: users), Self.moveDestination(from: from, after: to, userCount: users)) {
        case (.user(let i), .user(let j)):
            player.moveUserQueue(from: [i], to: j > i ? j + 1 : j)
        case (.upNext(let i), .upNext(let j)):
            player.moveUpNext(from: [i], to: j > i ? j + 1 : j)
        case (.user(let i), .upNext(let j)):
            let track = player.userQueue[i]
            player.removeUserQueue(at: [i])
            player.insertBaseUpNext(track, at: j)
        case (.upNext(let i), .user(let j)):
            let track = player.upNext[i]
            player.removeUpNext(at: [i])
            player.insertUpNext(track, at: j)
        }
        return true
    }

    /// Host: a guest's Play Next (accepted only while control is on; defers while peerOffline).
    fileprivate func guestPlayNext(_ ids: [String], generation gen: Int) {
        guard gen == generation, let host, host.guestControl() else { return }
        hostEnqueue += ids.map { (enqueueEpoch, $0, true) }
        pumpHostEnqueue()
    }

    private func dropGuestEnqueues() {
        enqueueEpoch += 1
        hostEnqueue = []
        hostEnqueueTask?.cancel(); hostEnqueueTask = nil
    }

    private func guestRequestValid(_ epoch: Int) -> Bool {
        epoch == enqueueEpoch && host?.guestControl() == true
    }

    /// One worker per epoch fetches guest tracks in arrival order. A worker
    /// from an older epoch stops (checked again after every fetch), so it can
    /// neither append a dropped track nor race a newer worker. Pauses without
    /// discarding accepted tracks while a peer is temporarily unreachable.
    private func pumpHostEnqueue() {
        guard !peerOffline, hostEnqueueTask == nil else { return }
        let epoch = enqueueEpoch
        hostEnqueueTask = Task {
            while epoch == enqueueEpoch, !Task.isCancelled, !hostEnqueue.isEmpty {
                if peerOffline { break }
                let (e, id, next) = hostEnqueue.removeFirst()
                guard guestRequestValid(e) else { continue }
                let found = try? await track(id: id)
                guard !Task.isCancelled else { break }
                if peerOffline {
                    if guestRequestValid(e) { hostEnqueue.insert((e, id, next), at: 0) }
                    break
                }
                guard let track = found, guestRequestValid(e), let host else { continue }
                if next {
                    // Publish before asking (playback may have moved on since
                    // the last tick) and after inserting, so the core's Play
                    // Next run matches the queue.
                    hostTick()
                    player.insertUpNext(track, at: Int(host.playNextOffset(trackIds: [id])))
                    hostTick()
                } else {
                    player.addToQueue(track)
                }
            }
            if epoch == enqueueEpoch { hostEnqueueTask = nil }
        }
    }

    /// Returns `true` when Listen Together handled the action (sent to the
    /// host or refused), `false` when the caller should act locally.
    private func route(_ cmd: LiveCommand) -> Bool {
        guard let guest else { return false }
        guard guestControl else { refuse(); return true }
        switch guest.sendCommand(command: cmd) {
        case .sent, .invalid: break
        case .unreachable: Chrome.shared.flash("Couldn't reach the host")
        case .notAllowed: refuse()
        case .busy: Chrome.shared.flash("Too many requests, try again in a moment")
        }
        return true
    }

    private func refuse() { Chrome.shared.flash("The host controls playback") }

    private var hostPlaying: Bool { guest?.target(latencyMs: 0)?.playing ?? false }

    /// Play/pause from the UI or the lock screen.
    func userToggle() {
        if refusesOffline() { return }
        if startHeldPlayback() { return }
        let playing = hostPlaying
        if resumeLocally(hostPlaying: playing) { return }
        if !route(playing ? .pause : .play) { player.toggle() }
    }

    func userPlay() {
        if refusesOffline() { return }
        if startHeldPlayback() { return }
        if resumeLocally(hostPlaying: hostPlaying) { return }
        if !route(.play), !player.isPlaying { player.toggle() }
    }

    /// Clears the guest's system pause. A guest with control can also start a paused host.
    private func resumeLocally(hostPlaying: Bool) -> Bool {
        guard guest != nil, player.liveEngine.systemPaused, hostPlaying || guestControl else { return false }
        player.liveEngine.clearSystemPause()
        return hostPlaying
    }

    private func startHeldPlayback() -> Bool {
        guard held, let host else { return false }
        host.startHeldPlayback()
        return true
    }
    func userPause() {
        if refusesOffline() { return }
        if heldPlayPause(play: false) { return }
        if !route(.pause) { if player.isPlaying { player.toggle() } }
    }

    func userNext() {
        if refusesOffline() { return }
        if !route(.next) { player.next() }
    }

    /// Seeks here, or for everyone through the host while following one with control.
    func seekPlayback(to secs: Double, exact: Bool = false) {
        if !userSeek(secs) { player.seek(to: secs, exact: exact) }
    }

    /// Seeking. Guests with control ask the host, which moves everyone at
    /// once; returns `false` when the caller should seek locally.
    func userSeek(_ secs: Double) -> Bool {
        if refusesOffline() { return true }
        if let guest, guestControl, !guest.hostSupportsSeek() {
            Chrome.shared.flash("The host's app is too old to seek for everyone")
            return true
        }
        return route(.seek(positionMs: Int64(max(secs, 0) * 1000)))
    }

    /// Previous track or a local play: guests always follow the host, and nobody changes
    /// playback while the peer is out of reach.
    func guestRefuses() -> Bool {
        if refusesOffline() { return true }
        guard guest != nil else { return false }
        refuse()
        return true
    }

    /// "Add to Queue". Guests ask the host to append the songs; returns
    /// `false` when the caller should queue locally.
    func userEnqueue(_ tracks: [Track]) -> Bool {
        refusesOffline() || send(tracks, next: false, flash: "Sent to the host's queue")
    }

    /// "Play Next". Guests ask the host to play the songs after the current
    /// one (a host without Play Next appends them); a host inserts them after
    /// earlier Play Next songs. Returns `false` when the caller should queue
    /// locally.
    func userPlayNext(_ tracks: [Track]) -> Bool {
        if refusesOffline() { return true }
        if let host {
            // The host's own Play Next joins the same run as the guests', so
            // neither jumps ahead of the other.
            for t in tracks {
                hostTick()
                player.insertUpNext(t, at: Int(host.playNextOffset(trackIds: [t.id])))
            }
            hostTick()
            Chrome.shared.flash("Playing next")
            return true
        }
        let supported = guest?.hostSupportsPlayNext() ?? false
        return send(tracks, next: supported, flash: supported ? "Sent to play next on the host" : "The host's app is too old for Play Next, added to the end of the queue")
    }

    /// Guest: may reorder and remove the upcoming songs of the shared queue.
    var canEditQueue: Bool { guestControl && guest?.hostSupportsQueueEdit() == true }
    var canEditShownQueue: Bool { canEditQueue && upNext.map(\.id) == sharedUpcomingIds }

    /// Guest: asks the host to apply a queue-page drag.
    func userMove(from: IndexSet, to: Int) {
        guard canEditShownQueue, let guest, from.count == 1, let i = from.first, upNext.indices.contains(i) else { return }
        if refusesOffline() { return }
        var rows = upNext
        let row = rows.remove(at: i)
        let k = min(to > i ? to - 1 : to, rows.count)
        guard k != i else { return }
        let after: String? = k == 0 ? guest.target(latencyMs: 0)?.itemId : rows[k - 1].id
        _ = route(.move(itemId: row.id, after: after))
    }

    /// Guest: a queue-page delete.
    func userRemove(at offsets: IndexSet) {
        guard canEditShownQueue, let i = offsets.first, upNext.indices.contains(i) else { return }
        if refusesOffline() { return }
        let id = upNext[i].id
        _ = route(.remove(itemId: id))
    }

    private func send(_ tracks: [Track], next: Bool, flash: String) -> Bool {
        guard guest != nil else { return false }
        guard guestControl else { refuse(); return true }
        let ids = tracks.map(\.id)
        outbox += stride(from: 0, to: ids.count, by: Self.maxEnqueue).map { (ids: Array(ids[$0..<min($0 + Self.maxEnqueue, ids.count)]), next: next) }
        pumpOutbox()
        Chrome.shared.flash(flash)
        return true
    }

    private static let maxEnqueue = 50
    private static let outboxRetries = 20

    /// Sends queue requests in order. When the command budget refuses one it
    /// waits for room; an unreachable host gets about 10 s of retries.
    private func pumpOutbox() {
        guard outboxTask == nil else { return }
        let gen = generation
        outboxTask = Task {
            while let chunk = outbox.first, gen == generation, let guest, guestControl {
                // A dead zone does not use up the retries: the requests wait for the reconnect.
                if peerOffline {
                    try? await Task.sleep(for: .milliseconds(500))
                    continue
                }
                switch chunk.next ? guest.sendPlayNext(trackIds: chunk.ids) : guest.sendCommand(command: .enqueue(trackIds: chunk.ids)) {
                case .sent:
                    outbox.removeFirst(); outboxFailures = 0
                    continue
                case .invalid:
                    outbox.removeFirst()
                    continue
                case .notAllowed:
                    outbox = []; outboxFailures = 0
                    refuse()
                case .busy: break
                case .unreachable:
                    outboxFailures += 1
                    if outboxFailures >= Self.outboxRetries {
                        outbox = []; outboxFailures = 0
                        Chrome.shared.flash("Couldn't reach the host")
                    }
                }
                if outbox.isEmpty { break }
                try? await Task.sleep(for: .milliseconds(500))
            }
            if gen == generation { outboxTask = nil }
        }
    }

    // MARK: host

    private static let hostRefresh: TimeInterval = 5

    private func sharedTrackIds() -> [String] {
        var ids: [String] = []
        if let c = player.current { ids.append(c.id) }
        ids += player.userQueue.map(\.id)
        ids += player.upNext.map(\.id)
        return Array(ids.prefix(500))
    }

    private func hostTick(queueEdit: LiveCommand? = nil) {
        guard let host else { return }
        let ids = sharedTrackIds()
        var force = false
        if let queueEdit {
            if let items = try? host.setQueueAfterEdit(trackIds: ids, edit: queueEdit) {
                itemIds = items; sentTrackIds = ids; force = true
            }
        } else if ids != sentTrackIds, let items = try? host.setQueue(trackIds: ids) {
            itemIds = items; sentTrackIds = ids; force = true
        }
        let item = player.current == nil ? nil : itemIds.first
        // A held player still means to play (see `LiveHost.playbackHeld`).
        let playing = player.liveEngine.liveHostPlaying || held
        let seekTarget = held ? player.liveSeekTarget : nil
        let starting = playing && (sent?.item != item || sent?.playing != true)
        let hostReady = (!held && !starting) || player.liveReady
        let pos = seekTarget ?? player.liveEngine.liveHostPosition
        let positionMs = Int64(pos * 1000)
        let now = ProcessInfo.processInfo.systemUptime
        if !force, let s = sent, s.item == item, s.playing == playing, s.hostReady == hostReady {
            let elapsed = now - s.at
            let expected = s.pos + (playing && !held ? elapsed : 0)
            let unchanged = held ? positionMs == Int64(s.pos * 1000) : abs(expected - pos) < 0.25
            if elapsed < Self.hostRefresh, unchanged { return }
        }
        host.setPlayback(itemId: item, trackId: player.current?.id, positionMs: positionMs, playing: playing, hostReady: hostReady)
        sent = (item, playing, pos, now, hostReady)
        if host.playbackHeld() { holdForGuests() }
    }

    private static let holdPoll: Duration = .milliseconds(50)

    /// Host: pauses the player while a new track waits for the guests to have
    /// it ready, then plays it for everyone at once.
    private func holdForGuests() {
        let first = !held
        // Set first: pausing publishes again, and a held player still means to play.
        held = true
        // Also a replacement track (Next while held), which loads to play.
        if player.isPlaying { player.pause() }
        guard first else { return }
        let gen = generation
        Task { [weak self] in
            while let self, gen == self.generation, self.held, self.host?.playbackHeld() == true {
                if self.player.isPlaying { self.player.pause() }
                try? await Task.sleep(for: Self.holdPoll)
            }
            guard let self, gen == self.generation, self.held else { return }
            self.held = false
            if !self.player.isPlaying { self.player.toggle() }
            self.hostTick()
        }
    }

    /// Host: something outside Listen Together paused playback (headphones
    /// unplugged, a call, a handoff to another device) while a new track
    /// waited for the guests. The wait ends without its automatic start.
    /// Returns whether it was held.
    @discardableResult
    func endHoldPaused() -> Bool {
        heldPlayPause(play: false)
    }

    /// Host: a play or pause asked while the player is held. A pause ends the
    /// wait and keeps the player paused; a play is what the release does
    /// anyway. Returns whether it was handled here.
    private func heldPlayPause(play: Bool) -> Bool {
        guard host != nil, held else { return false }
        if !play {
            held = false
            // A real pause: a replacement track still loading (Next while
            // held) would otherwise start on its own.
            if player.isPlaying { player.pause() }
            hostTick()
        }
        return true
    }

    // MARK: guest

    /// Only the manual offset: AVPlayer's position already is what is heard
    /// (it compensates Bluetooth and AirPlay itself), as desktop's is, so
    /// adding the system output latency put this guest ahead of the host.
    private var latencyMs: Int64 { Int64(extraLatencyMs) }

    private static func ms(_ v: Int64?) -> String { v.map(String.init) ?? "none" }

    @ObservationIgnored private var lastDiagAt = Date.distantPast
    @ObservationIgnored private var lastPath: LivePath?
    @ObservationIgnored private var lastDriftLogAt = Date.distantPast
    /// Latency the playing position was last aligned with.
    @ObservationIgnored private var alignedLatencyMs: Int64?

    /// Logs the network path and clock state when the path changes and every
    /// 10 s, so a slow same-network session can be told apart from a relay.
    private func logDiagnostics(_ guest: LiveGuest) {
        let now = Date()
        let d = guest.diagnostics()
        guard d.path != lastPath || now.timeIntervalSince(lastDiagAt) >= 10 else { return }
        lastPath = d.path; lastDiagAt = now
        Self.log.notice("path=\(String(describing: d.path), privacy: .public) pathRttMs=\(Self.ms(d.pathRttMs), privacy: .public) clockOffsetMs=\(Self.ms(d.clockOffsetMs), privacy: .public) clockRttMs=\(Self.ms(d.clockRttMs), privacy: .public) latencyMs=\(self.latencyMs)")
    }

    private func reportReady(_ guest: LiveGuest, target: LiveTarget?) {
        guard let t = target, !t.playing,
              let id = t.trackId, player.current?.id == id, !player.isPlaying, player.liveReady,
              abs(player.liveEngine.livePosition * 1000 - Double(t.positionMs)) <= Self.pausedSeekTolerance(t) else {
            guest.setReadyTarget(target: nil, suspended: player.liveEngine.systemPaused)
            return
        }
        guest.setReadyTarget(target: t, suspended: false)
    }

    private func guestTick() {
        guard let guest, mode == .joined else { return }
        let target = guest.target(latencyMs: latencyMs)
        defer { reportReady(guest, target: target) }
        logDiagnostics(guest)
        guard !player.awaitingLivePlay else { return }
        guard let t = target else { return }
        guard let trackId = t.trackId else {
            if player.isPlaying { player.toggle() }
            return
        }
        // Reload also when our copy ended (host repeating the same song).
        if player.current?.id != trackId || (!player.liveEngine.liveHasItem && !player.loading) {
            guard switching != trackId else { return }
            // Only a reload of the track already here is limited: the host may come back to a track within the interval.
            if player.current?.id == trackId {
                // Our copy finished naturally slightly ahead of the host within drift tolerance: wait for the next track.
                if player.liveEngine.liveEndedTrackId == trackId {
                    let guardSecs = min(Self.endGuard, player.duration / 2)
                    if player.duration > 0, t.positionMs > 0, Double(t.positionMs) / 1000 >= player.duration - guardSecs { return }
                } else if let l = loaded, l.id == trackId, Date().timeIntervalSince(l.at) < Self.reloadInterval {
                    return
                }
            }
            if player.current?.id != trackId, player.isPlaying { player.pause() }
            if let f = failedResolve, f.id == trackId, Date().timeIntervalSince(f.at) < Self.resolveRetry { return }
            lastPausedSeek = nil
            switching = trackId
            lookup &+= 1
            let op = lookup
            let gen = generation
            Task {
                let track = await resolve(trackId)
                guard gen == generation else { return }
                defer { if lookup == op { switching = nil } }
                guard lookup == op else { return }
                // Re-read the target: the host may have moved on while resolving.
                guard !player.awaitingLivePlay, let now = self.guest?.target(latencyMs: latencyMs),
                      now.trackId == trackId else { return }
                guard let track else {
                    failedResolve = (trackId, Date())
                    return
                }
                failedResolve = nil
                loaded = (trackId, Date())
                // A system pause (call, headphones unplugged) also holds a new
                // host track: it loads paused until the user or system resumes.
                player.liveEngine.livePlay([track], index: 0, at: Double(now.positionMs) / 1000,
                                playing: now.playing && !player.liveEngine.systemPaused)
            }
            return
        }
        // The host came back to the loaded track: any in-flight lookup for another one is stale.
        if switching != nil {
            switching = nil
            lookup &+= 1
        }
        if failedResolve?.id == trackId { failedResolve = nil }
        // Don't measure drift mid-seek or while rebuffering: the position is
        // frozen there, so the error looks huge and would trigger seek after seek.
        if player.loading || player.liveEngine.liveSeeking {
            if !t.playing, player.isPlaying { player.pause() }
            return
        }
        // Paused by the system (call, headphones unplugged): wait for the
        // user or the system to resume instead of restarting on the speaker.
        if t.playing && !player.isPlaying && player.liveEngine.systemPaused { return }
        if t.playing != player.isPlaying {
            if t.playing {
                lastPausedSeek = nil
                player.liveEngine.liveResume()
            } else {
                player.toggle()
                pausedSeek(trackId: trackId, target: t)
            }
            return
        }
        guard t.playing else {
            let suppressed = lastPausedSeek.map {
                $0.id == trackId && $0.revision == t.preparationRevision && abs($0.ms - t.positionMs) <= 500
                    && ($0.ok || Date().timeIntervalSince($0.at) < Self.pausedSeekRetry)
            } ?? false
            if !suppressed, abs(player.liveEngine.livePosition * 1000 - Double(t.positionMs)) > Self.pausedSeekTolerance(t) {
                pausedSeek(trackId: trackId, target: t)
            }
            return
        }
        lastPausedSeek = nil
        if player.resumeStalledFromCache() { return }
        // Measure only while audio really plays with a healthy buffer, and
        // not right after a start or a seek: a player that is still filling
        // reports a frozen position, i.e. a large fake error.
        guard player.liveEngine.liveAdvancing, player.liveEngine.liveBufferHealthy else { return }
        let now = Date()
        if let s = player.liveEngine.liveSeekEndedAt, now.timeIntervalSince(s) < Self.seekSettle { return }
        let actual = Int64(player.liveEngine.livePosition * 1000)
        // A change of the manual delay stays below core's tolerance: realign
        // once instead of never applying it.
        let lat = latencyMs
        let previous = alignedLatencyMs
        if previous == nil { alignedLatencyMs = lat }
        if let previous, abs(lat - previous) >= Self.latencyRealignMs, let t = guest.target(latencyMs: lat) {
            alignedLatencyMs = lat
            Self.log.notice("latency changed \(previous)->\(lat) ms, realigning")
            player.liveEngine.liveSeek(to: Double(t.positionMs) / 1000)
            return
        }
        if now.timeIntervalSince(lastDriftLogAt) >= 10 {
            lastDriftLogAt = now
            Self.log.notice("drift errMs=\(t.positionMs - actual)")
        }
        // Core decides: it ignores errors up to a few seconds, spaces its own
        // corrections, and follows host seeks at once. The playback speed is
        // never changed (a `rate` answer is ignored).
        guard case .seek(let ms) = guest.correction(latencyMs: latencyMs, actualMs: actual) else { return }
        Self.log.notice("drift seek errMs=\(ms - actual)")
        alignedLatencyMs = lat
        player.liveEngine.liveSeek(to: Double(ms) / 1000)
    }

    /// The host's position for the track loaded here (latency included).
    private func hostPosition() -> (secs: Double, playing: Bool, outputDelay: Double, unadjustedSecs: Double?)? {
        let lat = latencyMs
        guard let guest, let t = guest.target(latencyMs: lat),
              let id = t.trackId, id == player.current?.id else { return nil }
        // The player aligns to this answer (start, rebuffer): it is the
        // latency the position now matches.
        alignedLatencyMs = lat
        let unadjusted = lat == 0 ? t : guest.target(latencyMs: 0)
        let unadjustedSecs: Double? = unadjusted.flatMap {
            guard $0.itemId == t.itemId, $0.trackId == t.trackId, $0.playing == t.playing else { return nil }
            return Double($0.positionMs) / 1000
        }
        return (Double(t.positionMs) / 1000, t.playing, Double(lat) / 1000, unadjustedSecs)
    }

    private func pausedSeek(trackId: String, target: LiveTarget) {
        let gen = generation
        player.liveEngine.livePausedSeek(to: Double(target.positionMs) / 1000) { [weak self] ok in
            guard let self, self.generation == gen else { return }
            self.lastPausedSeek = (trackId, target.positionMs, target.preparationRevision, ok, Date())
        }
    }

    private static let log = Logger(subsystem: "dev.sdat", category: "live")
    /// Quiet time after a start or a drift seek before measuring again.
    private static let seekSettle: TimeInterval = 3
    private static let reloadInterval: TimeInterval = 5
    private static let resolveRetry: TimeInterval = 5
    private static func pausedSeekTolerance(_ target: LiveTarget) -> Double {
        target.preparationRevision == nil ? 1000 : 50
    }
    private static let pausedSeekRetry: TimeInterval = 1.5
    private static let endGuard: Double = 5
    /// Latency change that triggers one realigning seek (smaller ones are jitter).
    private static let latencyRealignMs: Int64 = 300

    private func recordDurations(_ tracks: [Track]) {
        guard let guest else { return }
        let durations = tracks.compactMap { t -> LiveTrackDuration? in
            let ms = Int64(t.durationSecs) * 1000
            return ms > 0 ? LiveTrackDuration(trackId: t.id, durationMs: ms) : nil
        }
        if !durations.isEmpty { guest.setTrackDurations(durations: durations) }
    }

    private func resolve(_ id: String) async -> Track? {
        if let t = cache[id] {
            recordDurations([t])
            return t
        }
        guard let t = try? await track(id: id) else { return nil }
        cache[id] = t
        recordDurations([t])
        return t
    }

    private func refreshUpNext() {
        guard let guest else { return }
        // Entries after the one playing (by item id, so repeated tracks stay distinct).
        let entries = guest.queue()
        let playing = guest.target(latencyMs: 0)?.itemId
        let start = playing.flatMap { p in entries.firstIndex { $0.itemId == p } }.map { $0 + 1 } ?? 1
        let next = Array(entries.dropFirst(start).prefix(30))
        let key = next.map(\.itemId)
        if sharedUpcomingIds != key { sharedUpcomingIds = key }
        if key == inFlightUpNextKey { return }
        if inFlightUpNextKey == nil, key == lastUpNextKey, upNext.map(\.id) == key { return }
        var seen = Set<String>()
        let missing = next.map(\.trackId).filter { seen.insert($0).inserted && cache[$0] == nil }
        let gen = generation
        upNextRefresh &+= 1
        let refresh = upNextRefresh
        upNextTask?.cancel()
        upNextTask = nil
        inFlightUpNextKey = nil
        if missing.isEmpty {
            let out = next.compactMap { e in cache[e.trackId].map { LiveRow(id: e.itemId, track: $0) } }
            lastUpNextKey = key
            upNextFailedAt = nil
            recordDurations(out.map(\.track))
            upNext = out
            player.setLiveCacheQueue(out.map(\.track))
            return
        }
        if let failedAt = upNextFailedAt, Date().timeIntervalSince(failedAt) < Self.resolveRetry { return }
        inFlightUpNextKey = key
        upNextTask = Task {
            defer { if gen == generation && refresh == upNextRefresh { inFlightUpNextKey = nil } }
            var fetchFailed = false
            do {
                let fetched = try await tracksByIds(ids: missing)
                guard gen == generation, refresh == upNextRefresh, !Task.isCancelled else { return }
                for t in fetched { cache[t.id] = t }
            } catch {
                fetchFailed = true
            }
            guard gen == generation, refresh == upNextRefresh, !Task.isCancelled else { return }
            let out = next.compactMap { e in cache[e.trackId].map { LiveRow(id: e.itemId, track: $0) } }
            if !fetchFailed && out.count == next.count {
                lastUpNextKey = key
                upNextFailedAt = nil
            } else {
                upNextFailedAt = Date()
            }
            recordDurations(out.map(\.track))
            upNext = out
            player.setLiveCacheQueue(out.map(\.track))
        }
    }
}

/// A guest's upcoming entry, keyed by the shared queue item id so the same
/// song queued twice gets two rows.
struct LiveRow: Identifiable {
    let id: String
    let track: Track
}

/// Guest-control callbacks, also from core threads.
final class LiveControlBridge: LiveControlObserver, LivePlayNextObserver, @unchecked Sendable {
    private let generation: Int
    init(generation: Int) { self.generation = generation }
    func onControlChanged(allowed: Bool) {
        let gen = generation
        Task { @MainActor in Live.shared.controlChanged(allowed, generation: gen) }
    }
    func onGuestCommand(peer: String, name: String, command: LiveCommand) {
        let gen = generation
        Task { @MainActor in Live.shared.guestCommand(command, generation: gen) }
    }
    func onGuestPlayNext(peer: String, name: String, trackIds: [String]) {
        let gen = generation
        Task { @MainActor in Live.shared.guestPlayNext(trackIds, generation: gen) }
    }
}

/// Callbacks arrive on core threads; hop to the main actor in FIFO publication order.
final class LiveBridge: LiveObserver, @unchecked Sendable {
    private let generation: Int
    init(generation: Int) { self.generation = generation }
    func onUpdate(update: LiveUpdate) {
        let gen = generation
        DispatchQueue.main.async { MainActor.assumeIsolated { Live.shared.handle(update, generation: gen) } }
    }
}
