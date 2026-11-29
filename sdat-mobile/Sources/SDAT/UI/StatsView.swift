import SwiftUI
import UIKit

/// Stats tab: the connected Last.fm user's week, month or year, or the Connect screen.
struct StatsView: View {
    var body: some View {
        @Bindable var store = StatsStore.shared
        let account = LastFmAccount.shared
        Group {
            if let user = account.name {
                StatsPageView(user: user, page: store.page(user), selection: $store.selection) { store.retry($0, user) }
                    .refreshable { await StatsStore.shared.refresh(user) }
                    .task(id: store.key(for: user)) { StatsStore.shared.ensure(user) }
            } else {
                StatsConnectView(connecting: account.connecting, error: account.error) { account.connect() }
            }
        }
        .navigationTitle("Stats")
        .scrollEdgeEffectStyle(.soft, for: .all)
        .profileToolbar(leaderboard: LastFmAccount.shared.name != nil)
    }
}

struct StatsPageView: View {
    let user: String
    let page: StatsPage
    @Binding var selection: StatsSelection
    let retry: (StatsSection) -> Void

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                PeriodControls(selection: $selection, range: page.overview.value?.range)
                switch page.overview {
                case .loading:
                    OverviewSkeleton()
                case .failed(let message):
                    ContentUnavailableView {
                        Label("Couldn't load stats", systemImage: "wifi.exclamationmark")
                    } description: { Text(message) } actions: {
                        Button("Retry") { retry(.overview) }.buttonStyle(.glass)
                    }
                    .padding(.top, 40)
                case .loaded(let overview):
                    loaded(overview)
                }
            }
            .padding(.top, 4)
            .padding(.bottom, 16)
        }
        .background(Color(.systemGroupedBackground))
        .collapsesChrome()
    }

    @ViewBuilder
    private func loaded(_ o: StatsOverview) -> some View {
        SummaryCard(overview: o, selection: selection)
        QuickFacts(overview: o, listening: page.listening, selection: selection)
        LoadCard(title: "Listening clock", state: page.listening, height: 270, retry: { retry(.listening) }) { l in
            ClockCard(listening: l)
        }
        LoadCard(title: "Genres", state: page.genres, retry: { retry(.genres) }) { g in
            GenresCard(genres: g, selection: selection)
        }
        TopArtists(items: o.topArtists)
        TopAlbums(items: o.topAlbums)
        TopTracks(items: o.topTracks)
        LoadCard(title: "Discoveries", state: page.discovery, retry: { retry(.discovery) }) { d in
            DiscoveriesCard(discoveries: d.discoveries, selection: selection)
        }
        .padding(.top, 8)
        LoadCard(title: "Listening fingerprint", state: page.discovery, height: 220, retry: { retry(.discovery) }) { d in
            FingerprintCard(metrics: d.fingerprint, selection: selection)
        }
        LoadCard(title: "Music by decade", state: page.decades, retry: { retry(.decades) }) { d in
            DecadesCard(decades: d)
        }
        LoadCard(title: "Mainstream score", state: page.mainstream, height: 40, retry: { retry(.mainstream) }) { m in
            MainstreamCard(mainstream: m, selection: selection)
        }
        LoadCard(title: friendsTitle, state: page.leaderboard, height: 180, retry: { retry(.leaderboard) }) { lb in
            FriendsCard(title: friendsTitle, leaderboard: lb)
        }
        if let matches = page.leaderboard.value?.matches, !matches.isEmpty {
            MatchesCard(matches: matches)
        }
        StatsFooter(user: user, updatedAt: page.updatedAt)
    }

    private var friendsTitle: String { selection.offset == 0 ? "Friends \(selection.thisName)" : "Friends" }
}

/// Week / Month / Year and the previous / next period.
struct PeriodControls: View {
    @Binding var selection: StatsSelection
    let range: StatsRange?

    var body: some View {
        VStack(spacing: 10) {
            PeriodPicker(selection: $selection)
            HStack(spacing: 12) {
                stepButton("chevron.left", "Previous \(selection.kind.noun)", enabled: true) { selection.offset += 1 }
                VStack(spacing: 0) {
                    Text(selection.title).font(.headline)
                    if let range {
                        Text(StatsFmt.range(range, selection.kind)).font(.footnote).foregroundStyle(.secondary)
                    } else {
                        Skeleton(width: 110, height: 12).padding(.vertical, 3)
                    }
                }
                .frame(maxWidth: .infinity)
                stepButton("chevron.right", "Next \(selection.kind.noun)", enabled: selection.offset > 0) {
                    if selection.offset > 0 { selection.offset -= 1 }
                }
            }
        }
        .padding(.horizontal, 20)
    }

    private func stepButton(_ icon: String, _ label: String, enabled: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: icon)
                .font(.system(size: 16, weight: .semibold))
                .foregroundStyle(enabled ? HierarchicalShapeStyle.primary : .tertiary)
                .frame(width: 36, height: 36)
                .contentShape(.circle)
        }
        .buttonStyle(.plain)
        .glassEffect(.regular.interactive(), in: .circle)
        .disabled(!enabled)
        .accessibilityLabel(label)
    }
}

struct PeriodPicker: View {
    @Binding var selection: StatsSelection

    var body: some View {
        // A new kind starts at its current period.
        Picker("Period", selection: Binding(get: { selection.kind }, set: { selection = StatsSelection(kind: $0) })) {
            Text("Week").tag(StatsPeriodKind.week)
            Text("Month").tag(StatsPeriodKind.month)
            Text("Year").tag(StatsPeriodKind.year)
        }
        .pickerStyle(.segmented)
    }
}

private struct OverviewSkeleton: View {
    var body: some View {
        StatsCard(spacing: 14) {
            Skeleton(width: 120, height: 34)
            Skeleton(height: 150, radius: 12)
            ForEach(0..<3, id: \.self) { _ in Skeleton(height: 22) }
        }
        StatsCard {
            HStack(spacing: 12) { Skeleton(height: 56, radius: 12); Skeleton(height: 56, radius: 12) }
            HStack(spacing: 12) { Skeleton(height: 56, radius: 12); Skeleton(height: 56, radius: 12) }
        }
        VStack(spacing: 12) { ForEach(0..<5, id: \.self) { _ in RowSkeleton() } }
            .padding(.horizontal, 20).padding(.top, 12)
    }
}

private struct SummaryCard: View {
    let overview: StatsOverview
    let selection: StatsSelection

    var body: some View {
        StatsCard(spacing: 14) {
            HStack(alignment: .bottom) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(overview.scrobbles.value.formatted()).font(.largeTitle.bold()).monospacedDigit()
                    Text(overview.scrobbles.value == 1 ? "scrobble" : "scrobbles").foregroundStyle(.secondary)
                }
                Spacer()
                Trend(count: overview.scrobbles, suffix: " vs \(selection.previousName)")
                    .font(.subheadline.weight(.semibold))
            }
            BucketChart(buckets: overview.buckets, kind: selection.kind)
            VStack(spacing: 0) {
                countRow("music.microphone", "Artists", overview.artists)
                Divider().padding(.leading, 40)
                countRow("square.stack", "Albums", overview.albums)
                Divider().padding(.leading, 40)
                countRow("music.note", "Tracks", overview.tracks)
            }
            .padding(.bottom, -6)
        }
    }

    private func countRow(_ icon: String, _ label: String, _ count: StatsCount) -> some View {
        HStack(spacing: 12) {
            Image(systemName: icon).font(.title3).foregroundStyle(.blue).frame(width: 28)
            Text(label)
            Spacer()
            Trend(count: count).font(.footnote)
            Text(count.value.formatted()).foregroundStyle(.secondary).monospacedDigit().frame(minWidth: 40, alignment: .trailing)
        }
        .frame(minHeight: 44)
    }
}

private struct QuickFacts: View {
    let overview: StatsOverview
    let listening: Load<StatsListening>
    let selection: StatsSelection

    var body: some View {
        let cols = [GridItem(.flexible(), spacing: 12, alignment: .topLeading), GridItem(.flexible(), alignment: .topLeading)]
        StatsCard {
            LazyVGrid(columns: cols, alignment: .leading, spacing: 16) {
                Fact(icon: "headphones", label: "Listening time",
                     value: fromListening { StatsFmt.duration($0.listeningSecs) },
                     sub: fromListening { "\(selection.previousTitle) \(StatsFmt.duration($0.previousListeningSecs))" })
                Fact(icon: "chart.bar", label: "Daily average", value: average(overview.scrobbles.value, overview.range),
                     sub: "scrobbles · \(selection.previousName) \(average(overview.scrobbles.previous, overview.previousRange))")
                mostActive
                Fact(icon: "clock", label: "Busiest hour",
                     value: fromListening { d in StatsFmt.peak(d.hours).map(StatsFmt.hour) ?? "–" },
                     sub: fromListening { d in StatsFmt.peak(d.hours).map { StatsFmt.scrobbles(d.hours[$0]) } ?? "" })
            }
        }
    }

    private var mostActive: Fact {
        let year = selection.kind == .year
        let top = overview.buckets.max { $0.scrobbles < $1.scrobbles }
        let value: String
        if let top, top.scrobbles > 0 {
            let date = StatsFmt.date(top.from)
            value = year ? date.formatted(.dateTime.month(.wide)) : date.formatted(.dateTime.weekday(.abbreviated).day().month(.abbreviated))
        } else {
            value = "–"
        }
        return Fact(icon: "flame", label: year ? "Most active month" : "Most active day", value: value,
                    sub: top.map { StatsFmt.scrobbles($0.scrobbles) } ?? "")
    }

    private func average(_ scrobbles: UInt32, _ range: StatsRange) -> String {
        (Int(scrobbles) / StatsFmt.days(range)).formatted()
    }

    /// `nil` keeps the placeholder while the listening loads; a dash stands in when it failed.
    private func fromListening(_ f: (StatsListening) -> String) -> String? {
        switch listening {
        case .loading: nil
        case .failed: "–"
        case .loaded(let d): f(d)
        }
    }
}

private struct Fact: View {
    let icon: String
    let label: String
    let value: String?
    let sub: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Label(label, systemImage: icon).font(.footnote).foregroundStyle(.secondary).lineLimit(1)
            if let value {
                Text(value).font(.title3.bold()).monospacedDigit().lineLimit(1).minimumScaleFactor(0.7)
                if let sub, !sub.isEmpty { Text(sub).font(.caption).foregroundStyle(.secondary).lineLimit(2) }
            } else {
                Skeleton(width: 80, height: 20).padding(.vertical, 2)
                Skeleton(width: 100, height: 10)
            }
        }
    }
}

private struct ClockCard: View {
    let listening: StatsListening

    var body: some View {
        let peak = StatsFmt.peak(listening.hours)
        StatsCard(spacing: 4) {
            CardHeader(title: "Listening clock",
                       detail: peak.map { "Busiest \(StatsFmt.hourSpan($0)) · \(listening.hours[$0].formatted())" })
            ClockFace(hours: listening.hours)
                .frame(maxWidth: .infinity)
                .padding(.vertical, 6)
            if listening.hoursSampled {
                Text("From a sample of this period's scrobbles.").font(.caption).foregroundStyle(.secondary)
            }
        }
    }
}

private struct GenresCard: View {
    let genres: StatsGenres
    let selection: StatsSelection
    @State private var periodOnly = false

    var body: some View {
        StatsCard(spacing: 10) {
            Text("Genres").font(.headline)
            if genres.series.isEmpty {
                Text("Last.fm has no tags for these artists yet.").font(.subheadline).foregroundStyle(.secondary)
            } else {
                Picker("Genres", selection: $periodOnly) {
                    Text("Last \(genres.points.count) \(kind.noun)s").tag(false)
                    Text(selection.title).tag(true)
                }
                .pickerStyle(.segmented)
                if periodOnly { shares } else { trend }
            }
        }
    }

    private var kind: StatsPeriodKind { selection.kind }

    @ViewBuilder private var trend: some View {
        GenreChart(points: genres.points, genres: genres.series)
        HStack {
            if let first = genres.points.first { Text(start(first)) }
            Spacer()
            if selection.offset == 0 {
                Text("This \(kind.noun)")
            } else if let last = genres.points.last {
                Text(start(last))
            }
        }
        .font(.caption).foregroundStyle(.secondary)
        FlowLayout(spacing: 14) {
            ForEach(genres.series.indices, id: \.self) { i in
                HStack(spacing: 6) {
                    Circle().fill(color(i)).frame(width: 8, height: 8)
                    Text(genres.series[i].name)
                }
                .font(.footnote).foregroundStyle(.secondary)
            }
        }
    }

    /// The series come biggest in the selected period first, so their order and colours match the trend.
    @ViewBuilder private var shares: some View {
        let last = genres.series.map { Double($0.shares.last ?? 0) }
        let most = max(last.max() ?? 1, 0.01)
        ForEach(genres.series.indices, id: \.self) { i in
            HStack(spacing: 10) {
                Text(genres.series[i].name).font(.footnote).lineLimit(1).frame(width: 96, alignment: .leading)
                ShareBar(value: last[i] / most, height: 14, radius: 4, minWidth: 4, track: false, color: color(i))
                Text(StatsFmt.share(Float(last[i]))).font(.footnote).monospacedDigit().foregroundStyle(.secondary)
                    .frame(width: 40, alignment: .trailing)
            }
            .accessibilityElement(children: .combine)
        }
        Text("Of the genres of \(selection.thisName)'s top artists, weighed by plays.").font(.caption).foregroundStyle(.secondary)
    }

    private func color(_ i: Int) -> Color { StatsPalette.series[i % StatsPalette.series.count] }

    private func start(_ secs: Int64) -> String {
        let d = StatsFmt.date(secs)
        switch kind {
        case .week: return d.formatted(.dateTime.day().month(.abbreviated))
        case .month: return d.formatted(.dateTime.month(.abbreviated).year())
        case .year: return d.formatted(.dateTime.year())
        }
    }
}

/// Section title with See all, which shows the whole list in place.
private struct TopHeader: View {
    let title: String
    let canExpand: Bool
    @Binding var expanded: Bool

    var body: some View {
        HStack(alignment: .firstTextBaseline) {
            Text(title).font(.title2.bold())
            Spacer()
            if canExpand {
                Button(expanded ? "Show less" : "See all") { withAnimation(.snappy) { expanded.toggle() } }
            }
        }
        .padding(.horizontal, 20).padding(.top, 12).padding(.bottom, 4)
    }
}

private struct TopArtists: View {
    let items: [StatsItem]
    @State private var expanded = false

    var body: some View {
        if !items.isEmpty {
            VStack(alignment: .leading, spacing: 10) {
                TopHeader(title: "Top artists", canExpand: items.count > 5, expanded: $expanded)
                ForEach(Array(items.prefix(expanded ? items.count : 5).enumerated()), id: \.offset) { _, a in
                    MediaRow(title: a.name, subtitle: subtitle(a), cover: a.imageUrl, round: true)
                        .padding(.horizontal, 16)
                }
            }
        }
    }

    /// "64 scrobbles · 1,017 all time".
    private func subtitle(_ a: StatsItem) -> String {
        let plays = StatsFmt.scrobbles(a.plays)
        guard let all = a.allTimePlays else { return plays }
        return "\(plays) · \(all.formatted()) all time"
    }
}

private struct TopAlbums: View {
    let items: [StatsItem]
    @State private var expanded = false
    private let cols = Array(repeating: GridItem(.flexible(), spacing: 12, alignment: .top), count: 3)

    var body: some View {
        if !items.isEmpty {
            VStack(alignment: .leading, spacing: 8) {
                TopHeader(title: "Top albums", canExpand: items.count > 3, expanded: $expanded)
                LazyVGrid(columns: cols, spacing: 16) {
                    ForEach(Array(items.prefix(expanded ? items.count : 3).enumerated()), id: \.offset) { _, a in
                        VStack(alignment: .leading, spacing: 6) {
                            Cover(url: a.imageUrl, radius: 10)
                            Text(a.name).font(.subheadline.weight(.semibold)).lineLimit(1)
                            Text("\(a.artist) · \(a.plays.formatted())").font(.caption).foregroundStyle(.secondary).lineLimit(1)
                        }
                    }
                }
                .padding(.horizontal, 20)
            }
        }
    }
}

private struct TopTracks: View {
    let items: [StatsItem]
    @State private var expanded = false

    var body: some View {
        if !items.isEmpty {
            VStack(alignment: .leading, spacing: 10) {
                TopHeader(title: "Top tracks", canExpand: items.count > 5, expanded: $expanded)
                ForEach(Array(items.prefix(expanded ? items.count : 5).enumerated()), id: \.offset) { _, t in
                    HStack(spacing: 12) {
                        Cover(url: t.imageUrl, size: 44, radius: 6)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(t.name).lineLimit(1)
                            Text(t.artist).font(.subheadline).foregroundStyle(.secondary).lineLimit(1)
                        }
                        Spacer(minLength: 0)
                        Text(t.plays.formatted()).font(.subheadline.monospacedDigit()).foregroundStyle(.secondary)
                            .accessibilityLabel(StatsFmt.scrobbles(t.plays))
                    }
                    .padding(.horizontal, 16)
                }
            }
        }
    }
}

private struct DiscoveriesCard: View {
    let discoveries: Discoveries
    let selection: StatsSelection

    var body: some View {
        StatsCard(spacing: 14) {
            CardHeader(title: "Discoveries", detail: "New to you \(selection.thisName)")
            HStack(alignment: .top, spacing: 8) {
                stat(discoveries.newArtists, "new artists")
                stat(discoveries.newAlbums, "new albums")
                stat(discoveries.newTracks, "new tracks")
            }
            if let a = discoveries.topNewArtist {
                Divider()
                HStack(spacing: 12) {
                    Cover(url: a.imageUrl, size: 44, circle: true)
                    VStack(alignment: .leading, spacing: 0) {
                        Text("Top new artist").font(.footnote).foregroundStyle(.secondary)
                        Text(a.name).lineLimit(1)
                    }
                    Spacer(minLength: 8)
                    Text(StatsFmt.scrobbles(a.plays)).font(.subheadline).foregroundStyle(.secondary)
                }
            }
        }
    }

    private func stat(_ share: Float, _ label: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(StatsFmt.share(share)).font(.title3.bold()).monospacedDigit()
            Text(label).font(.footnote).foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

private struct FingerprintCard: View {
    let metrics: [FingerprintMetric]
    let selection: StatsSelection

    var body: some View {
        StatsCard(spacing: 14) {
            VStack(alignment: .leading, spacing: 2) {
                Text("Listening fingerprint").font(.headline)
                HStack(spacing: 12) {
                    HStack(spacing: 6) { Capsule().fill(Color.blue).frame(width: 14, height: 6); Text("You") }
                    HStack(spacing: 6) { Rectangle().fill(Color.primary).frame(width: 2, height: 12); Text(selection.previousTitle) }
                }
                .font(.footnote).foregroundStyle(.secondary)
            }
            ForEach(metrics, id: \.kind) { m in
                let now = String(Int(m.value.rounded())), before = String(Int(m.previous.rounded()))
                VStack(alignment: .leading, spacing: 6) {
                    HStack {
                        Text(m.kind.label)
                        Spacer()
                        Text("\(now) \(Text("/ \(before)").foregroundStyle(.secondary))").monospacedDigit()
                    }
                    .font(.subheadline)
                    ShareBar(value: Double(m.value) / 100, marker: Double(m.previous) / 100)
                    Text(m.kind.note(selection.kind)).font(.caption).foregroundStyle(.secondary)
                }
                .accessibilityElement(children: .combine)
            }
        }
    }
}

private struct DecadesCard: View {
    let decades: [Decade]

    var body: some View {
        let top = decades.max { $0.scrobbles < $1.scrobbles }
        let most = Double(max(top?.scrobbles ?? 1, 1))
        StatsCard(spacing: 10) {
            CardHeader(title: "Music by decade", detail: "Scrobbles")
            if decades.isEmpty {
                Text("No release years found for these albums.").font(.subheadline).foregroundStyle(.secondary)
            }
            ForEach(decades, id: \.startYear) { d in
                HStack(spacing: 10) {
                    Text(String(d.startYear) + "s").font(.footnote).foregroundStyle(.secondary).frame(width: 48, alignment: .leading)
                    ShareBar(value: Double(d.scrobbles) / most, height: 14, radius: 4, minWidth: 4, track: false)
                    Text(d.scrobbles.formatted()).font(.footnote).monospacedDigit().frame(width: 44, alignment: .trailing)
                }
                .accessibilityElement(children: .combine)
            }
            if let top, !top.topAlbum.isEmpty {
                Text("Top album of the \(String(top.startYear))s: \(top.topAlbum)").font(.caption).foregroundStyle(.secondary)
            }
        }
    }
}

private struct MainstreamCard: View {
    let mainstream: Mainstream
    let selection: StatsSelection

    var body: some View {
        StatsCard(spacing: 10) {
            HStack(alignment: .firstTextBaseline) {
                Text("Mainstream score").font(.headline)
                Spacer()
                Text(StatsFmt.score(mainstream.score)).font(.title3.bold()).monospacedDigit()
            }
            ShareBar(value: Double(mainstream.score) / 100)
            HStack {
                Text("Obscure")
                Spacer()
                if let comparison { Text(comparison) }
                Spacer()
                Text("Mainstream")
            }
            .font(.caption).foregroundStyle(.secondary)
            if let artist = mainstream.mostObscureArtist {
                Text("Most obscure artist: \(Text(artist).foregroundStyle(.primary))")
                    .font(.subheadline).foregroundStyle(.secondary)
            }
        }
    }

    private var comparison: String? {
        guard let previous = mainstream.previous else { return nil }
        let d = Int(mainstream.score.rounded()) - Int(previous.rounded())
        if d == 0 { return "Same as \(selection.previousName)" }
        return d > 0 ? "Up \(d) on \(selection.previousName)" : "Down \(-d) on \(selection.previousName)"
    }
}

/// The top of the leaderboard, always with the user in it.
private struct FriendsCard: View {
    let title: String
    let leaderboard: Leaderboard

    var body: some View {
        StatsCard(spacing: 0) {
            HStack(alignment: .firstTextBaseline) {
                Text(title).font(.headline)
                Spacer()
                Button("Leaderboard") { Chrome.shared.push(.leaderboard) }
            }
            .padding(.bottom, 8)
            ForEach(rows, id: \.name) { e in
                HStack(spacing: 12) {
                    Text(e.rank.formatted()).font(.subheadline.weight(.semibold)).monospacedDigit()
                        .foregroundStyle(.secondary).frame(width: 22, alignment: .leading)
                    FriendAvatar(name: e.name, url: e.imageUrl)
                    Text(e.isYou ? "You" : e.name).fontWeight(e.isYou ? .semibold : .regular).lineLimit(1)
                    Spacer(minLength: 8)
                    Text(e.scrobbles.formatted()).font(.subheadline).monospacedDigit().foregroundStyle(.secondary)
                }
                .frame(minHeight: 52)
                .padding(.horizontal, 16)
                .background(e.isYou ? Color.primary.opacity(0.1) : Color.clear)
                .padding(.horizontal, -16)
                .accessibilityElement(children: .combine)
            }
            if leaderboard.entries.count <= 1 {
                Text("Add friends on Last.fm to see how you compare.").font(.subheadline).foregroundStyle(.secondary)
                    .padding(.top, 8)
            }
        }
    }

    private var rows: [FriendStats] {
        let top = Array(leaderboard.entries.prefix(4))
        if top.contains(where: \.isYou) { return top }
        guard let you = leaderboard.entries.first(where: \.isYou) else { return top }
        return Array(top.prefix(3)) + [you]
    }
}

private struct MatchesCard: View {
    let matches: [MusicalMatch]

    var body: some View {
        StatsCard(spacing: 10) {
            CardHeader(title: "Musical matches")
            ForEach(Array(matches.enumerated()), id: \.offset) { _, m in
                HStack(spacing: 12) {
                    Cover(url: m.imageUrl, size: 44, radius: 6, circle: m.kind == .topArtist)
                    line(m).font(.subheadline)
                    Spacer(minLength: 0)
                }
            }
        }
    }

    private func line(_ m: MusicalMatch) -> Text {
        switch m.kind {
        case .topArtist: Text("You and \(m.friend) both had \(Text(m.name).bold()) as top artist")
        case .topTrack: Text("\(Text(m.name).bold()) by \(m.artist) was also \(m.friend)’s top track")
        }
    }
}

private struct StatsFooter: View {
    let user: String
    let updatedAt: Date?

    var body: some View {
        TimelineView(.periodic(from: .now, by: 60)) { ctx in
            let text = updatedAt.map { "Data from Last.fm · updated \(Fmt.ago($0, now: ctx.date))" } ?? "Data from Last.fm"
            if let url = URL(string: "https://www.last.fm/user/\(user)") {
                Link(destination: url) { Label(text, systemImage: "music.note.list") }
            } else {
                Label(text, systemImage: "music.note.list")
            }
        }
        .font(.footnote).foregroundStyle(.secondary)
        .padding(.horizontal, 20).padding(.top, 4)
    }
}

/// Shown until a Last.fm name is known.
struct StatsConnectView: View {
    let connecting: Bool
    let error: String?
    let connect: () -> Void

    var body: some View {
        ScrollView {
            VStack(spacing: 20) {
                ClockFace(hours: StatsFmt.sampleHours, size: 200, dimmed: true)
                VStack(spacing: 8) {
                    Text("See how you listen").font(.title.bold())
                    Text("Connect Last.fm and SDAT scrobbles what you play. Your week, month and year show up here, with a leaderboard of your Last.fm friends.")
                        .foregroundStyle(.secondary)
                }
                .multilineTextAlignment(.center)
                Button(action: connect) {
                    Label(connecting ? "Connecting…" : "Connect Last.fm", systemImage: "link")
                        .font(.headline)
                        .frame(maxWidth: .infinity, minHeight: 36)
                }
                .buttonStyle(.glassProminent)
                .disabled(connecting)
                if let error { ErrorBanner(text: error) }
                Text("Already scrobbling from another app? Those plays count too. You can disconnect any time in Settings.")
                    .font(.footnote).foregroundStyle(.secondary).multilineTextAlignment(.center)
            }
            .padding(.horizontal, 32).padding(.top, 28)
        }
        .collapsesChrome()
    }
}
