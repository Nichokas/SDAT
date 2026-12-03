import Foundation
import Observation

/// The songs of a playlist page. Its moves keep going to TIDAL after the page closes.
@MainActor @Observable
final class PlaylistSongs {
    private(set) var order = SongOrder()
    private(set) var loading = false
    /// No more pages to ask for.
    private(set) var finished = false
    /// Every song is in and in the playlist's own order, so a move has the whole list to land in.
    private(set) var movable = false
    private(set) var error: String?
    let sort: TrackOrder?
    private let id: String
    private let account = OwnPlaylists.shared.account
    @ObservationIgnored private var pager: TrackPager?
    @ObservationIgnored private var fetched = 0
    /// The songs loaded again after a failed move; they replace the list once all are in.
    @ObservationIgnored private var reloaded: [Track]?
    /// The moves being sent, by playlist: the same playlist opened again must not load the order before them.
    private static var sending: [String: Task<Void, Never>] = [:]

    /// Without `sort`, in the playlist's own order.
    init(id: String, sort: TrackOrder? = nil) {
        self.id = id
        self.sort = sort
    }

    var saving: Bool { !order.waiting.isEmpty }
    var started: Bool { pager != nil }

    func load() async {
        guard !loading, !finished, error == nil else { return }
        loading = true
        defer { loading = false }
        // A reload is part of sending.
        if reloaded == nil { await Self.sending[id]?.value }
        let pager = self.pager ?? playlistTracks(id: id, order: sort)
        self.pager = pager
        do {
            while !Task.isCancelled {
                guard let page = try await pager.nextPage() else {
                    finish(complete: true)
                    return
                }
                let remaining = 5000 - fetched
                let songs = page.count > remaining ? Array(page.prefix(remaining)) : page
                if reloaded != nil { reloaded? += songs } else { order.append(songs) }
                fetched += songs.count
                if page.count > remaining {
                    finish(complete: false)
                    return
                }
            }
        } catch is CancellationError {
            return
        } catch {
            self.error = friendlyMessage(error)
        }
    }

    func clearError() { error = nil }

    func remove(_ itemId: String) {
        order.remove(itemId)
        reloaded?.removeAll { $0.playlistItemId == itemId }
    }

    func move(from: IndexSet, to: Int) {
        let idle = !saving
        guard movable, let from = from.first, order.move(from: from, to: to), idle else { return }
        Self.sending[id] = Task { await send() }
    }

    private func finish(complete: Bool) {
        if let reloaded { order = SongOrder(reloaded) }
        reloaded = nil
        finished = true
        movable = complete && sort == nil
    }

    /// One at a time, in order: a move names its place in the list the one before it left.
    private func send() async {
        while let move = order.waiting.first {
            do {
                try await OwnPlaylists.shared.change(as: account) {
                    try await moveInPlaylist(playlistId: id, trackId: move.trackId, itemId: move.itemId, beforeItemId: move.before)
                }
                order.confirm()
            } catch {
                order.rollBack()
                if error is CancellationError { return }
                Chrome.shared.flash("Song not moved. \(playlistMessage(error))")
                // Loaded again, since TIDAL can have made a move whose answer was lost.
                movable = false
                finished = false
                fetched = 0
                pager = nil
                reloaded = []
                await load()
                return
            }
        }
    }
}
