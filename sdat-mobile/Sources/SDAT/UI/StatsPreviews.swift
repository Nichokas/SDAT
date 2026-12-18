#if DEBUG
import SwiftUI

/// Fictional data for the Stats previews.
enum StatsFixtures {
    /// Monday 23 November 2026, UTC.
    static let monday: Int64 = 1_795_392_000
    static let day: Int64 = 86_400

    static func artist(_ name: String, _ plays: UInt32, allTime: UInt32? = nil) -> StatsItem {
        StatsItem(name: name, artist: "", plays: plays, imageUrl: nil, allTimePlays: allTime)
    }

    static func item(_ name: String, _ artist: String, _ plays: UInt32) -> StatsItem {
        StatsItem(name: name, artist: artist, plays: plays, imageUrl: nil, allTimePlays: nil)
    }

    static let overview = StatsOverview(
        range: StatsRange(from: monday, to: monday + 7 * day),
        previousRange: StatsRange(from: monday - 7 * day, to: monday),
        scrobbles: StatsCount(value: 1284, previous: 937),
        artists: StatsCount(value: 312, previous: 279),
        albums: StatsCount(value: 401, previous: 371),
        tracks: StatsCount(value: 688, previous: 598),
        buckets: ([251, 140, 175, 230, 180, 212, 96] as [UInt32]).enumerated().map { i, n in
            StatsBucket(from: monday + Int64(i) * day, scrobbles: n)
        },
        topArtists: [
            artist("Mira Lane", 64, allTime: 1017), artist("Harbour Kids", 41, allTime: 388), artist("Saint Ivory", 37, allTime: 290),
            artist("Nova Reyes", 29, allTime: 151), artist("The Lanterns", 22, allTime: 97), artist("Wren Okafor", 14, allTime: 14),
        ],
        topAlbums: [
            item("Harbour Lights", "Mira Lane", 38), item("Glass Season", "Saint Ivory", 25), item("Low Orbit", "Nova Reyes", 19),
            item("Coastline", "Harbour Kids", 17),
        ],
        topTracks: [
            item("Night Drive", "Mira Lane", 18), item("Paper Moons", "Mira Lane", 14), item("Glasshouse", "Saint Ivory", 12),
            item("Coastline", "Harbour Kids", 11), item("Static Bloom", "Nova Reyes", 10), item("Lantern Song", "The Lanterns", 9),
        ]
    )

    static let hours: [UInt32] = [8, 3, 1, 0, 0, 0, 2, 6, 14, 20, 22, 24, 28, 14, 19, 31, 52, 48, 45, 63, 57, 41, 30, 17]
    static let listening = StatsListening(hours: hours, hoursSampled: false, listeningSecs: 270_000,
                                          previousListeningSecs: 194_400)

    static let genres = StatsGenres(
        points: (0..<8).map { monday - Int64(7 - $0) * 7 * day },
        series: [
            GenreSeries(name: "pop", shares: [0.70, 0.74, 0.80, 0.77, 0.85, 0.88, 0.82, 0.89]),
            GenreSeries(name: "electronic", shares: [0.42, 0.48, 0.55, 0.50, 0.61, 0.58, 0.66, 0.72]),
            GenreSeries(name: "indie", shares: [0.60, 0.57, 0.52, 0.55, 0.49, 0.51, 0.47, 0.49]),
            GenreSeries(name: "rock", shares: [0.35, 0.40, 0.38, 0.44, 0.41, 0.46, 0.50, 0.44]),
            GenreSeries(name: "female vocalists", shares: [0.20, 0.22, 0.25, 0.24, 0.28, 0.30, 0.29, 0.31]),
        ]
    )

    static let discovery = StatsDiscovery(
        discoveries: Discoveries(newArtists: 0.18, newAlbums: 0.30, newTracks: 0.28, topNewArtist: artist("Wren Okafor", 14)),
        fingerprint: [
            FingerprintMetric(kind: .consistency, value: 57, previous: 81),
            FingerprintMetric(kind: .discoveryRate, value: 18, previous: 15),
            FingerprintMetric(kind: .variance, value: 37, previous: 28),
            FingerprintMetric(kind: .concentration, value: 25, previous: 61),
            FingerprintMetric(kind: .replayRate, value: 22, previous: 32),
        ]
    )

    static let decades = [
        Decade(startYear: 1970, scrobbles: 22, topAlbum: "Paper Moons"),
        Decade(startYear: 1980, scrobbles: 41, topAlbum: "Static Bloom"),
        Decade(startYear: 1990, scrobbles: 96, topAlbum: "Coastline"),
        Decade(startYear: 2000, scrobbles: 133, topAlbum: "Glass Season"),
        Decade(startYear: 2010, scrobbles: 310, topAlbum: "Low Orbit"),
        Decade(startYear: 2020, scrobbles: 682, topAlbum: "Harbour Lights"),
    ]

    static let mainstream = Mainstream(score: 47, previous: 47, mostObscureArtist: "Wren Okafor")

    static func friend(_ name: String, _ scrobbles: UInt32, artists: UInt32, rank: UInt32, previous: UInt32,
                       top: String, now: String? = nil, you: Bool = false) -> FriendStats {
        FriendStats(name: name, imageUrl: nil, isYou: you, scrobbles: scrobbles, artists: artists, rank: rank,
                    previousRank: previous, topArtist: top, nowPlaying: now)
    }

    static let leaderboard = Leaderboard(
        range: overview.range,
        entries: [
            friend("Sam", 1612, artists: 280, rank: 1, previous: 2, top: "Mira Lane"),
            friend("Maya", 1433, artists: 344, rank: 2, previous: 2, top: "Saint Ivory"),
            friend("mira_lane_fan", 1284, artists: 312, rank: 3, previous: 5, top: "Mira Lane", you: true),
            friend("Leo", 978, artists: 190, rank: 4, previous: 2, top: "The Lanterns"),
            friend("Alex", 702, artists: 221, rank: 5, previous: 6, top: "Nova Reyes"),
            friend("Robin", 655, artists: 150, rank: 6, previous: 5, top: "Harbour Kids", now: "Saint Ivory – Glasshouse"),
            friend("Jordan", 412, artists: 98, rank: 7, previous: 7, top: "Harbour Kids"),
            friend("Kai", 88, artists: 40, rank: 8, previous: 7, top: "Wren Okafor"),
        ],
        matches: [
            MusicalMatch(friend: "Sam", kind: .topArtist, name: "Mira Lane", artist: "", imageUrl: nil),
            MusicalMatch(friend: "Maya", kind: .topTrack, name: "Night Drive", artist: "Mira Lane", imageUrl: nil),
        ]
    )

    static let loaded = StatsPage(overview: .loaded(overview), listening: .loaded(listening), genres: .loaded(genres),
                                  discovery: .loaded(discovery), decades: .loaded(decades), mainstream: .loaded(mainstream),
                                  leaderboard: .loaded(leaderboard), updatedAt: Date().addingTimeInterval(-120))
    static let sectionsLoading = StatsPage(overview: .loaded(overview), listening: .loaded(listening))
    static let failed = StatsPage(overview: .failed("Can't reach Last.fm. Check your connection."))
    static let sectionFailed: StatsPage = {
        var page = loaded
        page.genres = .failed("Last.fm: Rate limit exceeded")
        return page
    }()
}

struct StatsView_Previews: PreviewProvider {
    @MainActor static func page(_ p: StatsPage, source: StatsSource = .lastFm(user: "mira_lane_fan")) -> some View {
        NavigationStack {
            StatsPageView(source: source, page: p, selection: .constant(StatsSelection())) { _ in }
                .navigationTitle("Stats")
        }
    }

    static var previews: some View {
        page(StatsFixtures.loaded).previewDisplayName("Loaded")
        page(StatsPage()).previewDisplayName("Loading")
        page(StatsFixtures.sectionsLoading).previewDisplayName("Sections loading")
        page(StatsFixtures.failed).previewDisplayName("Error")
        page(StatsFixtures.sectionFailed).previewDisplayName("Section error")
        page(StatsFixtures.loaded, source: .device).previewDisplayName("This device")
    }
}
#endif
