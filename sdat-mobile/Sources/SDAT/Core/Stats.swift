import Foundation

/// One section of the Stats screen: loading until the core answers, then its value or a message.
enum Load<Value> {
    case loading
    case loaded(Value)
    case failed(String)

    var value: Value? { if case .loaded(let v) = self { v } else { nil } }
}

struct StatsSelection: Hashable {
    var kind: StatsPeriodKind = .week
    /// 0 is the current period, 1 the one before.
    var offset: UInt32 = 0
}

/// Everything shown for one source and period.
struct StatsPage {
    var overview: Load<StatsOverview> = .loading
    var listening: Load<StatsListening> = .loading
    var genres: Load<StatsGenres> = .loading
    var discovery: Load<StatsDiscovery> = .loading
    var decades: Load<[Decade]> = .loading
    var mainstream: Load<Mainstream> = .loading
    var leaderboard: Load<Leaderboard> = .loading
    var updatedAt: Date?
}

/// In page order, which is the order they load in.
enum StatsSection: CaseIterable { case overview, listening, genres, discovery, decades, mainstream, leaderboard }

/// Stats per source and period, kept in memory while the app runs. Pull to refresh loads one again.
@MainActor @Observable
final class StatsStore {
    static let shared = StatsStore()

    var selection = StatsSelection()
    private(set) var pages: [Key: StatsPage] = [:]
    private var generation: UInt64 = 0
    /// The newest request per page and section: an older one, or one from before `reset()`, publishes nothing.
    @ObservationIgnored private var latest: [Key: [PartialKeyPath<StatsPage>: Int]] = [:]
    /// The newest run per page: a run started before a refresh or `reset()` stops starting sections.
    @ObservationIgnored private var runs: [Key: Int] = [:]
    @ObservationIgnored private var requests = 0

    /// `start` is when the current period began: an offset names a different week, month or year once
    /// a new one begins.
    struct Key: Hashable {
        let source: StatsSource
        let selection: StatsSelection
        let start: Date
        let generation: UInt64
    }

    /// Last.fm only when the user picked it in Settings and a name is known; otherwise the plays on this device.
    var source: StatsSource {
        if Preferences.shared.statsFromLastFm, let user = LastFmAccount.shared.name { return .lastFm(user: user) }
        return .device
    }

    func key(for source: StatsSource) -> Key {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = .current
        calendar.firstWeekday = 2
        let unit: Calendar.Component = switch selection.kind {
        case .week: .weekOfYear
        case .month: .month
        case .year: .year
        }
        let start = calendar.dateInterval(of: unit, for: Date())?.start ?? .distantPast
        return Key(source: source, selection: selection, start: start, generation: generation)
    }

    func page(_ key: Key) -> StatsPage { pages[key] ?? StatsPage() }

    /// Starts loading the selected period unless it is loaded or loading.
    func ensure(_ key: Key) {
        guard key.generation == generation else { return }
        if let p = pages[key], !p.overview.isFailed { return }
        pages[key] = StatsPage()
        Task { await run(key) }
    }

    /// Loads the selected period again, keeping what is shown until each answer arrives.
    func refresh(_ key: Key) async {
        guard key.generation == generation else { return }
        if pages[key] == nil { pages[key] = StatsPage() }
        await run(key)
    }

    /// Reads the plays recorded by SDAT again after a sync, if they were shown.
    func reloadDevice() async {
        let device = key(for: .device)
        if pages[device] != nil { await refresh(device) }
    }

    func retry(_ section: StatsSection, _ key: Key) {
        guard key.generation == generation else { return }
        if section == .overview {
            pages[key] = StatsPage()
            Task { await run(key) }
        } else {
            Task { _ = await load(section, key, fromScratch: true) }
        }
    }

    func reset() {
        generation &+= 1
        latest = [:]
        runs = [:]
        pages = [:]
        selection = StatsSelection()
    }

    /// One section after the other: the core sends only a few Last.fm requests at a time, so the cards
    /// further up would otherwise wait for lookups made for the ones below.
    private func run(_ key: Key) async {
        requests &+= 1
        let id = requests
        guard await load(.overview, key), key.generation == generation else { return }
        // Claimed only now, so that a refresh whose overview fails leaves the run it interrupted going.
        runs[key] = id
        pages[key]?.updatedAt = Date()
        for section in StatsSection.allCases.dropFirst() {
            guard runs[key] == id else { return }
            _ = await load(section, key)
        }
    }

    private func load(_ section: StatsSection, _ key: Key, fromScratch: Bool = false) async -> Bool {
        let source = key.source
        // Genres, the mainstream score and the leaderboard need Last.fm: the device stats leave them out.
        let user: String? = if case .lastFm(let name) = source { name } else { nil }
        switch section {
        case .overview: return await fetch(key, \.overview, fromScratch, source, statsOverview(generation:source:period:))
        case .listening: return await fetch(key, \.listening, fromScratch, source, statsListening(generation:source:period:))
        case .genres:
            guard let user else { return false }
            return await fetch(key, \.genres, fromScratch, user, lastfmStatsGenres(generation:user:period:))
        case .discovery: return await fetch(key, \.discovery, fromScratch, source, statsDiscovery(generation:source:period:))
        case .decades: return await fetch(key, \.decades, fromScratch, source, statsDecades(generation:source:period:))
        case .mainstream:
            guard let user else { return false }
            return await fetch(key, \.mainstream, fromScratch, user, lastfmStatsMainstream(generation:user:period:))
        case .leaderboard:
            guard let user else { return false }
            return await fetch(key, \.leaderboard, fromScratch, user, lastfmLeaderboard(generation:user:period:))
        }
    }

    /// Stores the answer in `section`. A failed refresh keeps the data already shown and flashes the error.
    private func fetch<T, Who: Sendable>(_ key: Key, _ section: WritableKeyPath<StatsPage, Load<T>>, _ fromScratch: Bool, _ who: Who,
                                         _ call: (UInt64, Who, StatsPeriod) async throws -> T) async -> Bool {
        guard key.generation == generation else { return false }
        if fromScratch { pages[key]?[keyPath: section] = .loading }
        requests &+= 1
        let request = requests
        latest[key, default: [:]][section] = request
        let period = StatsPeriod(kind: key.selection.kind, offset: key.selection.offset,
                                 utcOffsetSecs: Int32(TimeZone.current.secondsFromGMT()))
        do {
            let value = try await call(lastfmStatsGeneration(), who, period)
            guard latest[key]?[section] == request else { return false }
            pages[key, default: StatsPage()][keyPath: section] = .loaded(value)
            return true
        } catch {
            guard latest[key]?[section] == request else { return false }
            let message = friendlyMessage(error)
            if pages[key]?[keyPath: section].value != nil {
                Chrome.shared.flash(message)
            } else {
                pages[key, default: StatsPage()][keyPath: section] = .failed(message)
            }
            return false
        }
    }
}

extension Load {
    var isFailed: Bool { if case .failed = self { true } else { false } }
}
