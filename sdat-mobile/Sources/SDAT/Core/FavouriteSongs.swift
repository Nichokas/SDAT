import Foundation
import Observation

/// The genres to offer as chips: the ones in `kept`, then the most common.
func genreChips(_ genres: [GenreCount], keeping kept: [GenreCount] = []) -> [GenreCount] {
    let ids = Set(kept.map(\.id))
    return Array((kept + genres.filter { !ids.contains($0.id) }).prefix(12))
}

/// The favourite songs in one order; another order is another object, so late answers of the old one go nowhere.
@MainActor @Observable
final class FavouriteSongs {
    let order: TrackOrder?
    private(set) var genre: GenreCount?
    private(set) var chips: [GenreCount]
    private(set) var error: String?
    /// Every page is in.
    private(set) var done = false
    private(set) var pages = 0
    private var songs: [FavouriteTrack] = []
    private var genres: [GenreCount] = []
    private let account = OwnPlaylists.shared.account
    @ObservationIgnored private var pager: FavouriteTracksPager?
    @ObservationIgnored private var running: Task<Void, Never>?

    init(order: TrackOrder?, genre: GenreCount? = nil, chips: [GenreCount] = []) {
        self.order = order
        self.genre = genre
        self.chips = chips
    }

    /// Without the songs of other genres and the ones unfavourited since the list loaded.
    var shown: [Track] {
        let genre = self.genre?.id
        return songs
            .filter { song in genre.map { song.genreIds.contains($0) } ?? true }
            .map(\.track)
            .filter { Favs.shared.known($0.id) != false }
    }

    /// A genre is chosen and more of its songs may come.
    var filling: Bool { genre != nil && !done && error == nil }

    /// Chooses `genre`, or clears it if it is the chosen one.
    func toggle(_ genre: GenreCount) {
        self.genre = self.genre?.id == genre.id ? nil : genre
        if self.genre == nil { chips = genreChips(genres) }
    }

    /// Asks for the next page, or waits for the one already asked for.
    func more() async {
        if running == nil, !done, error == nil {
            running = Task {
                await load()
                running = nil
            }
        }
        await running?.value
    }

    func fill() async {
        while filling, !Task.isCancelled { await more() }
    }

    func clearError() { error = nil }

    private func load() async {
        guard account == OwnPlaylists.shared.account else { return drop() }
        let pager = self.pager ?? favouriteTracks(order: order)
        self.pager = pager
        do {
            let page = try await pager.nextPage()
            guard account == OwnPlaylists.shared.account else { return drop() }
            guard let page else {
                done = true
                return
            }
            pages += 1
            songs += page.tracks
            genres = page.genres
            // In place while one is chosen, or a chip would move away under the finger.
            chips = genreChips(genres, keeping: genre == nil ? [] : chips)
            Favs.shared.listed(page.tracks.map(\.track.id))
        } catch {
            guard account == OwnPlaylists.shared.account else { return drop() }
            self.error = friendlyMessage(error)
        }
    }

    /// Another account signed in.
    private func drop() {
        (songs, genres, chips, genre, done) = ([], [], [], nil, true)
    }
}
