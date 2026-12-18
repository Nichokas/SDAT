import SwiftUI
import UIKit

/// The user's Last.fm friends ranked for the period selected on the Stats tab.
struct LeaderboardView: View {
    var body: some View {
        @Bindable var store = StatsStore.shared
        let source = store.source
        Group {
            if case .lastFm = source {
                let key = store.key(for: source)
                let page = store.page(key)
                LeaderboardPage(state: Self.state(page), selection: $store.selection) {
                    store.retry(page.overview.isFailed ? .overview : .leaderboard, key)
                }
                .refreshable { await StatsStore.shared.refresh(key) }
                .task(id: key) { StatsStore.shared.ensure(key) }
            }
        }
        .navigationTitle("Friends")
        .navigationBarTitleDisplayMode(.inline)
    }

    /// The leaderboard loads after the overview, so the overview's error stands in for it.
    private static func state(_ page: StatsPage) -> Load<Leaderboard> {
        if case .failed(let message) = page.overview { return .failed(message) }
        return page.leaderboard
    }
}

struct LeaderboardPage: View {
    let state: Load<Leaderboard>
    @Binding var selection: StatsSelection
    let retry: () -> Void
    @State private var rankBy = RankBy.scrobbles

    enum RankBy: String, CaseIterable {
        case scrobbles = "Scrobbles"
        case artists = "Artists"
    }

    struct Ranked {
        let entry: FriendStats
        let rank: Int
        let value: UInt32
        /// Places gained since the previous period; only known for scrobbles.
        let moved: Int?
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                VStack(spacing: 10) {
                    PeriodPicker(selection: $selection)
                    HStack {
                        Text(rangeLine).font(.footnote).foregroundStyle(.secondary).lineLimit(1)
                        Spacer(minLength: 8)
                        rankMenu
                    }
                }
                .padding(.horizontal, 20)
                switch state {
                case .loading:
                    VStack(spacing: 18) { ForEach(0..<8, id: \.self) { _ in RowSkeleton() } }
                        .padding(.horizontal, 20).padding(.top, 8)
                case .failed(let message):
                    ContentUnavailableView {
                        Label("Couldn't load your friends", systemImage: "wifi.exclamationmark")
                    } description: { Text(message) } actions: {
                        Button("Retry", action: retry).buttonStyle(.glass)
                    }
                    .padding(.top, 40)
                case .loaded(let leaderboard):
                    let rows = ranked(leaderboard)
                    if let me = rows.first(where: \.entry.isYou) { summary(me, rows) }
                    VStack(spacing: 0) {
                        ForEach(rows, id: \.entry.name) { r in row(r, lead: rows.first?.value ?? 1) }
                    }
                }
            }
            .padding(.top, 4)
            .padding(.bottom, 16)
        }
        .background(Color(.systemGroupedBackground))
    }

    private var rangeLine: String {
        let range = state.value.map { StatsFmt.range($0.range, selection.kind) }
        guard selection.offset == 0 else { return [selection.title, range].compactMap { $0 }.joined(separator: " · ") }
        let reset = switch selection.kind {
        case .week: "resets Monday"
        case .month: "resets on the 1st"
        case .year: "resets on 1 January"
        }
        return [range, reset].compactMap { $0 }.joined(separator: " · ")
    }

    private var rankMenu: some View {
        Menu {
            Picker("Rank by", selection: $rankBy) {
                ForEach(RankBy.allCases, id: \.self) { r in Text(r.rawValue).tag(r) }
            }
        } label: {
            HStack(spacing: 6) {
                Text(rankBy.rawValue)
                Image(systemName: "chevron.up.chevron.down").font(.caption)
            }
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(.primary)
            .padding(.horizontal, 14)
            .frame(height: 34)
            .glassEffect(.regular.interactive(), in: .capsule)
        }
        .accessibilityLabel("Rank by")
        .accessibilityValue(rankBy.rawValue)
    }

    private func ranked(_ leaderboard: Leaderboard) -> [Ranked] {
        switch rankBy {
        case .scrobbles:
            return leaderboard.entries.sorted { $0.rank < $1.rank }.map { e in
                Ranked(entry: e, rank: Int(e.rank), value: e.scrobbles, moved: Int(e.previousRank) - Int(e.rank))
            }
        case .artists:
            let sorted = leaderboard.entries.sorted { a, b in
                a.artists != b.artists ? a.artists > b.artists : a.name.localizedCaseInsensitiveCompare(b.name) == .orderedAscending
            }
            return sorted.enumerated().map { i, e in Ranked(entry: e, rank: i + 1, value: e.artists, moved: nil) }
        }
    }

    private func unit(_ n: UInt32) -> String {
        switch rankBy {
        case .scrobbles: StatsFmt.scrobbles(n)
        case .artists: "\(n.formatted()) \(n == 1 ? "artist" : "artists")"
        }
    }

    private func summary(_ me: Ranked, _ rows: [Ranked]) -> some View {
        StatsCard {
            HStack(spacing: 14) {
                Text(StatsFmt.ordinal(me.rank))
                    .font(.title3.bold()).foregroundStyle(.white).minimumScaleFactor(0.6)
                    .frame(width: 56, height: 56)
                    .background(Color.blue, in: .circle)
                VStack(alignment: .leading, spacing: 2) {
                    Text("You’re \(StatsFmt.ordinal(me.rank)) of \(rows.count)").font(.headline)
                    if let moved = me.moved {
                        HStack(spacing: 4) {
                            if moved != 0 { Image(systemName: moved > 0 ? "arrow.up.right" : "arrow.down.right") }
                            Text(movedLine(moved))
                        }
                        .font(.subheadline).foregroundStyle(.secondary)
                    }
                    if let gap = gapLine(me, rows) { Text(gap).font(.footnote).foregroundStyle(.secondary) }
                }
            }
        }
    }

    private func movedLine(_ moved: Int) -> String {
        let places = abs(moved) == 1 ? "place" : "places"
        if moved > 0 { return "Up \(moved) \(places) since \(selection.previousName)" }
        if moved < 0 { return "Down \(-moved) \(places) since \(selection.previousName)" }
        return "Same place as \(selection.previousName)"
    }

    /// "149 scrobbles behind Maya", or how far ahead the leader is.
    private func gapLine(_ me: Ranked, _ rows: [Ranked]) -> String? {
        if me.rank > 1, me.rank - 2 < rows.count {
            let above = rows[me.rank - 2]
            return "\(unit(above.value - min(above.value, me.value))) behind \(above.entry.name)"
        }
        if rows.count > 1 {
            let next = rows[1]
            return "\(unit(me.value - min(me.value, next.value))) ahead of \(next.entry.name)"
        }
        return "Add friends on Last.fm to see how you compare."
    }

    private func row(_ r: Ranked, lead: UInt32) -> some View {
        HStack(spacing: 12) {
            Text(r.rank.formatted()).font(.headline).monospacedDigit().foregroundStyle(.secondary).frame(width: 26)
            FriendAvatar(name: r.entry.name, url: r.entry.imageUrl, size: 40)
            VStack(alignment: .leading, spacing: 3) {
                Text(r.entry.isYou ? "You" : r.entry.name).fontWeight(r.entry.isYou ? .semibold : .regular).lineLimit(1)
                Group {
                    if let playing = r.entry.nowPlaying {
                        Text("Listening now · \(playing)").foregroundStyle(.blue)
                    } else if let artist = r.entry.topArtist {
                        Text("Top artist: \(artist)").foregroundStyle(.secondary)
                    }
                }
                .font(.footnote).lineLimit(1)
                ShareBar(value: Double(r.value) / Double(max(lead, 1)), height: 4, radius: 2, minWidth: 2)
            }
            VStack(alignment: .trailing, spacing: 2) {
                Text(r.value.formatted()).font(.headline).monospacedDigit()
                if let moved = r.moved {
                    HStack(spacing: 3) {
                        if moved != 0 { Image(systemName: moved > 0 ? "arrow.up" : "arrow.down") }
                        Text(moved == 0 ? "no change" : abs(moved).formatted())
                    }
                    .font(.caption).foregroundStyle(.secondary)
                }
            }
            .frame(minWidth: 56, alignment: .trailing)
        }
        .padding(.vertical, 6).padding(.leading, 16).padding(.trailing, 20)
        .frame(minHeight: 62)
        .background(r.entry.isYou ? Color.primary.opacity(0.1) : Color.clear)
        .accessibilityElement(children: .combine)
    }
}

/// Trophy next to the profile button on the Stats tab.
struct LeaderboardButton: View {
    var body: some View {
        Button { Chrome.shared.push(.leaderboard) } label: {
            Image(systemName: "trophy")
                .font(.system(size: 17, weight: .semibold))
                .foregroundStyle(.primary)
                .frame(width: 44, height: 44)
        }
        .buttonStyle(.plain)
        .glassEffect(.regular.interactive(), in: .circle)
        .accessibilityLabel("Friends leaderboard")
    }
}

#if DEBUG
struct LeaderboardView_Previews: PreviewProvider {
    @MainActor static func page(_ state: Load<Leaderboard>) -> some View {
        NavigationStack {
            LeaderboardPage(state: state, selection: .constant(StatsSelection())) {}
                .navigationTitle("Friends").navigationBarTitleDisplayMode(.inline)
        }
    }

    static var previews: some View {
        page(.loaded(StatsFixtures.leaderboard)).previewDisplayName("Loaded")
        page(.loading).previewDisplayName("Loading")
        page(.failed("Can't reach Last.fm. Check your connection.")).previewDisplayName("Error")
    }
}
#endif
