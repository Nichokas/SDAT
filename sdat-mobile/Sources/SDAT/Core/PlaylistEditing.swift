import Foundation

/// Trims what the core trims (`str::trim`); `CharacterSet.whitespacesAndNewlines` is not the same set.
func coreTrimmed(_ text: String) -> String {
    let scalars = text.unicodeScalars
    guard let first = scalars.firstIndex(where: { !$0.properties.isWhitespace }),
          let last = scalars.lastIndex(where: { !$0.properties.isWhitespace }) else { return "" }
    return String(scalars[first...last])
}

/// A playlist's name and description while they are typed, by the rules of the core's `playlists.rs`.
struct PlaylistDraft {
    var name: String
    var description: String
    private let savedDescription: String

    static let maxName = 250
    static let maxDescription = 500

    init(name: String = "", description: String = "") {
        self.name = name
        self.description = description
        savedDescription = description
    }

    /// `nil` when the user did not change it: an old playlist can have one longer than the limit.
    var changedDescription: String? {
        let text = coreTrimmed(description)
        return text == coreTrimmed(savedDescription) ? nil : text
    }

    // The core counts Unicode scalars, not the characters `count` counts.
    var nameTooLong: Bool { coreTrimmed(name).unicodeScalars.count > Self.maxName }
    var descriptionTooLong: Bool { (changedDescription ?? "").unicodeScalars.count > Self.maxDescription }
    var isValid: Bool { !coreTrimmed(name).isEmpty && !nameTooLong && !descriptionTooLong }
}

/// Whether the picker's search finds `name`; an empty search finds every playlist.
func playlistMatches(_ name: String, _ search: String) -> Bool {
    let search = coreTrimmed(search)
    return search.isEmpty || name.range(of: search, options: [.caseInsensitive, .diacriticInsensitive]) != nil
}

/// What this device changed in the account's playlists: TIDAL's lists can lag behind it.
struct PlaylistEdits {
    /// Newest first.
    private(set) var created: [OwnPlaylist] = []
    private(set) var deleted: Set<String> = []
    private(set) var names: [String: String] = [:]
    private var descriptions: [String: String] = [:]

    mutating func create(_ playlist: OwnPlaylist) {
        created.insert(playlist, at: 0)
    }

    mutating func update(_ id: String, name: String, description: String?) {
        names[id] = name
        if let description { descriptions[id] = description }
    }

    mutating func delete(_ id: String) {
        deleted.insert(id)
    }

    func applied(to list: [OwnPlaylist]) -> [OwnPlaylist] {
        let listed = Set(list.map(\.id))
        return (created.filter { !listed.contains($0.id) } + list)
            .filter { !deleted.contains($0.id) }
            .map { p in
                var p = p
                p.name = names[p.id] ?? p.name
                return p
            }
    }

    /// `withCreated` puts the new playlists TIDAL does not list yet first.
    func applied(to list: [Playlist], withCreated: Bool = false) -> [Playlist] {
        let listed = Set(list.map(\.id))
        let new = withCreated ? created.filter { !listed.contains($0.id) } : []
        return (new.map {
            Playlist(id: $0.id, title: $0.name, description: "", isMix: false, creator: nil, coverUrl: nil,
                     coverUrlLarge: nil, trackCount: 0, durationSecs: 0, updatedAt: nil)
        } + list)
            .filter { !deleted.contains($0.id) }
            .map { applied(to: $0) }
    }

    func applied(to playlist: Playlist) -> Playlist {
        var p = playlist
        p.title = names[p.id] ?? p.title
        p.description = descriptions[p.id] ?? p.description
        return p
    }
}

/// One occurrence of a song, by its item ID, going before another or to the end.
struct SongMove: Equatable {
    var trackId: String
    var itemId: String
    var before: String?

    func applied(to songs: [Track]) -> [Track] {
        var songs = songs
        guard let from = songs.firstIndex(where: { $0.playlistItemId == itemId }) else { return songs }
        let song = songs.remove(at: from)
        let to = before.flatMap { id in songs.firstIndex { $0.playlistItemId == id } } ?? songs.endIndex
        songs.insert(song, at: to)
        return songs
    }
}

/// A playlist's songs as TIDAL has them, and as shown with the moves that have not reached it yet.
struct SongOrder {
    private(set) var confirmed: [Track] = []
    private(set) var shown: [Track] = []
    private(set) var waiting: [SongMove] = []

    init(_ songs: [Track] = []) {
        confirmed = songs
        shown = songs
    }

    mutating func append(_ songs: [Track]) {
        confirmed += songs
        show()
    }

    mutating func remove(_ itemId: String) {
        confirmed.removeAll { $0.playlistItemId == itemId }
        show()
    }

    /// Moves the row at `from` before the row at `to`, as `onMove` gives them. False when nothing moves.
    mutating func move(from: Int, to: Int) -> Bool {
        guard to != from, to != from + 1, let itemId = shown[from].playlistItemId else { return false }
        // A row without an item ID cannot be named to TIDAL, so the song lands after it.
        let before = shown[to...].lazy.compactMap(\.playlistItemId).first { $0 != itemId }
        let move = SongMove(trackId: shown[from].id, itemId: itemId, before: before)
        let moved = move.applied(to: shown)
        guard moved != shown else { return false }
        waiting.append(move)
        shown = moved
        return true
    }

    /// The first waiting move reached TIDAL.
    mutating func confirm() {
        guard !waiting.isEmpty else { return }
        confirmed = waiting.removeFirst().applied(to: confirmed)
    }

    mutating func rollBack() {
        waiting = []
        show()
    }

    private mutating func show() {
        shown = waiting.reduce(confirmed) { $1.applied(to: $0) }
    }
}

/// Rows by item ID, since a song can be in a playlist twice; the ones without one by song and occurrence.
func playlistRows(_ songs: [Track]) -> [(key: String, track: Track)] {
    var seen: [String: Int] = [:]
    return songs.map { t in
        if let itemId = t.playlistItemId { return (itemId, t) }
        let n = seen[t.id, default: 0]
        seen[t.id] = n + 1
        return ("\(t.id)#\(n)", t)
    }
}
