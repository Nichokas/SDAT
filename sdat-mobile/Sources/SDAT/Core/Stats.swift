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

/// Everything shown for one user and period. The overview loads first; details and the leaderboard
/// load together once it is in.
struct StatsPage {
    var overview: Load<StatsOverview> = .loading
    var details: Load<StatsDetails> = .loading
    var leaderboard: Load<Leaderboard> = .loading
    var updatedAt: Date?
}

enum StatsSection { case overview, details, leaderboard }

/// Stats per user and period, kept in memory while the app runs. Pull to refresh loads one again.
@MainActor @Observable
final class StatsStore {
    static let shared = StatsStore()

    var selection = StatsSelection()
    private(set) var pages: [Key: StatsPage] = [:]
    /// The newest request per page and section: an older one, or one from before `reset()`, publishes nothing.
    @ObservationIgnored private var latest: [Key: [PartialKeyPath<StatsPage>: Int]] = [:]
    @ObservationIgnored private var requests = 0

    /// `start` is when the current period began: an offset names a different week, month or year once
    /// a new one begins.
    struct Key: Hashable {
        var user: String
        var selection: StatsSelection
        var start: Date
    }

    func key(for user: String) -> Key {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = .current
        calendar.firstWeekday = 2
        let unit: Calendar.Component = switch selection.kind {
        case .week: .weekOfYear
        case .month: .month
        case .year: .year
        }
        let start = calendar.dateInterval(of: unit, for: Date())?.start ?? .distantPast
        return Key(user: user, selection: selection, start: start)
    }

    func page(_ user: String) -> StatsPage { pages[key(for: user)] ?? StatsPage() }

    /// Starts loading the selected period unless it is loaded or loading.
    func ensure(_ user: String) {
        let key = self.key(for: user)
        if let p = pages[key], !p.overview.isFailed { return }
        pages[key] = StatsPage()
        Task { await run(key) }
    }

    /// Loads the selected period again, keeping what is shown until each answer arrives.
    func refresh(_ user: String) async {
        let key = self.key(for: user)
        if pages[key] == nil { pages[key] = StatsPage() }
        await run(key)
    }

    func retry(_ section: StatsSection, _ user: String) {
        let key = self.key(for: user)
        switch section {
        case .overview:
            pages[key] = StatsPage()
            Task { await run(key) }
        case .details:
            pages[key]?.details = .loading
            Task { _ = await fetch(key, \.details, lastfmStatsDetails(user:period:)) }
        case .leaderboard:
            pages[key]?.leaderboard = .loading
            Task { _ = await fetch(key, \.leaderboard, lastfmLeaderboard(user:period:)) }
        }
    }

    func reset() {
        latest = [:]
        pages = [:]
        selection = StatsSelection()
    }

    private func run(_ key: Key) async {
        guard await fetch(key, \.overview, lastfmStatsOverview(user:period:)) else { return }
        pages[key]?.updatedAt = Date()
        let details = Task { await fetch(key, \.details, lastfmStatsDetails(user:period:)) }
        let leaderboard = Task { await fetch(key, \.leaderboard, lastfmLeaderboard(user:period:)) }
        _ = await (details.value, leaderboard.value)
    }

    /// Stores the answer in `section`. A failed refresh keeps the data already shown and flashes the error.
    private func fetch<T>(_ key: Key, _ section: WritableKeyPath<StatsPage, Load<T>>,
                          _ call: (String, StatsPeriod) async throws -> T) async -> Bool {
        requests &+= 1
        let request = requests
        latest[key, default: [:]][section] = request
        let period = StatsPeriod(kind: key.selection.kind, offset: key.selection.offset,
                                 utcOffsetSecs: Int32(TimeZone.current.secondsFromGMT()))
        do {
            let value = try await call(key.user, period)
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
