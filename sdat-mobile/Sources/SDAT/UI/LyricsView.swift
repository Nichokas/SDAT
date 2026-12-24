import SwiftUI

/// The playing track's lyrics; they fill the area the player gives them.
struct LyricsView: View {
    let id: String

    // A new track starts over, so a late answer for the last one has nowhere to land.
    var body: some View { TrackLyrics(id: id).id(id) }
}

private struct TrackLyrics: View {
    let id: String
    @State private var state: LoadState
    @State private var attempt = 0

    private enum LoadState {
        case loading, loaded(Lyrics?), failed(String)
    }

    /// Coming back online tries a failed load again.
    private struct Attempt: Equatable {
        let number: Int
        let online: Bool
    }

    init(id: String) {
        self.id = id
        // Lyrics at hand show in the first frame, without a flash of the skeleton.
        _state = State(initialValue: LyricsCache.known(id).map { LoadState.loaded($0) } ?? .loading)
    }

    var body: some View {
        ZStack {
            switch state {
            case .loading: skeleton
            case .loaded(.synced(let lines)?): SyncedLyrics(lines: lines)
            case .loaded(.plain(let text)?): plain(text)
            case .loaded(nil):
                ContentUnavailableView("No lyrics for this song", systemImage: "quote.bubble")
            case .failed(let message):
                ContentUnavailableView {
                    Label("Couldn't load the lyrics", systemImage: "wifi.exclamationmark")
                } description: { Text(message) } actions: {
                    Button("Retry") { state = .loading; attempt += 1 }.buttonStyle(.glass)
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .task(id: Attempt(number: attempt, online: Connectivity.shared.online)) { await load() }
    }

    private func load() async {
        if case .loaded = state { return }
        do {
            let found = try await LyricsCache.load(id)
            guard !Task.isCancelled else { return }
            withAnimation(.smooth(duration: 0.25)) { state = .loaded(found) }
        } catch {
            guard !Task.isCancelled else { return }
            let message = friendlyMessage(error)
            withAnimation(.smooth(duration: 0.25)) { state = .failed(message) }
        }
    }

    /// Bars where the first lines will be.
    private var skeleton: some View {
        GeometryReader { geo in
            VStack(alignment: .leading, spacing: 26) {
                ForEach([0.8, 0.6, 0.9, 0.5] as [CGFloat], id: \.self) { Skeleton(width: geo.size.width * $0, height: 28, radius: 8) }
            }
            .padding(.top, geo.size.height * SyncedLyrics.rest + 13)
        }
        .clipped()
        .accessibilityElement()
        .accessibilityLabel("Loading lyrics")
    }

    private func plain(_ text: String) -> some View {
        ScrollView {
            Text(text).font(.title3.weight(.semibold)).lineSpacing(8)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 48)
                .environment(\.layoutDirection, text.layoutDirection)
        }
        .scrollIndicators(.hidden)
        .mask { EdgeFade() }
    }
}

/// The last few tracks' lyrics, nil for a track without any.
@MainActor enum LyricsCache {
    private static var recent: [(id: String, lyrics: Lyrics?)] = []
    private static var loading: [String: Task<Lyrics?, Error>] = [:]

    /// Has the lyrics at hand for when the view opens. A failure stays silent: the view asks again and shows its own.
    static func preload(_ id: String) async { _ = try? await load(id) }

    /// The outer nil is a track not asked about yet.
    fileprivate static func known(_ id: String) -> Lyrics?? {
        recent.first { $0.id == id }.map { $0.lyrics }
    }

    fileprivate static func load(_ id: String) async throws -> Lyrics? {
        if let found = known(id) { return found }
        // A view that opens during the preload waits for its answer instead of asking twice.
        if let task = loading[id] { return try await task.value }
        let task = Task<Lyrics?, Error> {
            let found = try await lyrics(trackId: id)
            return found
        }
        loading[id] = task
        defer { loading[id] = nil }
        let found = try await task.value
        recent = [(id: id, lyrics: found)] + recent.filter { $0.id != id }.prefix(19)
        return found
    }
}

/// Follows playback; a tap on a line seeks to it, and scrolling by hand stops the following for a while.
private struct SyncedLyrics: View {
    let lines: [LyricLine]
    @Environment(Player.self) private var player
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var active: Int?
    @State private var browsing = Browsing()

    private struct Browsing: Equatable {
        var on = false
        var moving = false
    }

    /// Where the active line rests, as a part of the height.
    static let rest: CGFloat = 0.25

    var body: some View {
        GeometryReader { geo in
            ScrollViewReader { proxy in
                ScrollView {
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(lines.indices, id: \.self) { i in line(i).id(i) }
                    }
                    // Room for the first and the last line to rest at the same height as the others.
                    .padding(.top, geo.size.height * Self.rest)
                    .padding(.bottom, geo.size.height * 0.6)
                }
                .scrollIndicators(.hidden)
                .mask { EdgeFade() }
                .onScrollPhaseChange { _, phase in
                    if phase == .interacting { browsing.on = true }
                    browsing.moving = phase == .interacting || phase == .decelerating
                }
                .task(id: browsing) {
                    guard browsing.on, !browsing.moving else { return }
                    try? await Task.sleep(for: .seconds(4))
                    if !Task.isCancelled { browsing.on = false }
                }
                .onChange(of: active) { follow(proxy, animated: true) }
                .onChange(of: browsing.on) { follow(proxy, animated: true) }
                .onChange(of: geo.size) { follow(proxy, animated: false) }
                .onAppear {
                    active = Self.line(at: player.position + Clock.lead, in: lines)
                    follow(proxy, animated: false)
                }
            }
        }
        .background { Clock(lines: lines, active: $active) }
    }

    private func follow(_ proxy: ScrollViewProxy, animated: Bool) {
        guard !browsing.on else { return }
        withAnimation(animated && !reduceMotion ? .smooth(duration: 0.5) : nil) {
            proxy.scrollTo(active ?? 0, anchor: UnitPoint(x: 0, y: Self.rest))
        }
    }

    /// The line sung at `secs`; nil before the first.
    static func line(at secs: Double, in lines: [LyricLine]) -> Int? {
        lines.lastIndex { $0.startSecs <= secs }
    }

    private func line(_ i: Int) -> some View {
        let text = lines[i].text
        return Button {
            guard !Live.shared.playbackLocked else { return }
            browsing.on = false
            Live.shared.seekPlayback(to: lines[i].startSecs, exact: true)
        } label: {
            Text(text.isEmpty ? "♪" : text)
                .font(.title.bold())
                .multilineTextAlignment(.leading)
                .foregroundStyle(Color.primary.opacity(opacity(of: i)))
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 10)
                .contentShape(.rect)
                .environment(\.layoutDirection, text.layoutDirection)
        }
        .buttonStyle(.plain)
        // Not `.disabled`, which would dim the lyrics of every guest.
        .allowsHitTesting(!Live.shared.playbackLocked)
        .animation(.smooth(duration: 0.3), value: opacity(of: i))
        .accessibilityLabel(text.isEmpty ? "Instrumental" : text)
        .accessibilityAddTraits(i == active ? .isSelected : [])
    }

    /// Lines dim with their distance from the active one, but all read equally well while the user looks through them.
    private func opacity(of i: Int) -> Double {
        let distance = abs(i - (active ?? -1))
        if distance == 0 { return 1 }
        return browsing.on ? 0.65 : max(0.65 - 0.1 * Double(distance), 0.3)
    }

    /// Reads the position ticks, so they re-render this and not every line.
    private struct Clock: View {
        let lines: [LyricLine]
        @Binding var active: Int?
        @Environment(Player.self) private var player

        /// A line starts to light up this early, so it is lit when it is sung.
        static let lead = 0.15
        /// How far a position may fall behind the clock that lit a line before that line is taken back.
        private static let jitter = 0.1
        /// The longest wait trusted to the clock: positions come every 0.25 s, and none come while playback stalls.
        private static let maxWait = 0.5

        private struct Tick: Equatable {
            let secs: Double
            let advancing: Bool
        }

        var body: some View {
            let tick = Tick(secs: player.position, advancing: player.isPlaying && !player.waiting)
            Color.clear.task(id: tick) { await follow(tick) }
        }

        /// Shows the line sung at the tick, then the next one on its time instead of on the tick after it.
        private func follow(_ tick: Tick) async {
            let at = tick.secs + Self.lead
            if SyncedLyrics.line(at: at + Self.jitter, in: lines) != active { show(SyncedLyrics.line(at: at, in: lines)) }
            let next = (active ?? -1) + 1
            guard tick.advancing, next < lines.count else { return }
            let wait = lines[next].startSecs - at
            guard wait <= Self.maxWait else { return }
            try? await Task.sleep(for: .seconds(max(wait, 0)))
            if !Task.isCancelled { show(next) }
        }

        private func show(_ line: Int?) {
            if line != active { active = line }
        }
    }
}

private extension String {
    /// The direction of the first letter's script, whatever the direction of the app.
    var layoutDirection: LayoutDirection {
        guard let letter = unicodeScalars.first(where: { $0.properties.isAlphabetic }) else { return .leftToRight }
        switch letter.value {
        case 0x0590...0x08FF, 0xFB1D...0xFDFF, 0xFE70...0xFEFF: return .rightToLeft
        default: return .leftToRight
        }
    }
}

/// Lets scrolled text fade out at both ends instead of being cut.
private struct EdgeFade: View {
    var body: some View {
        LinearGradient(stops: [
            .init(color: .clear, location: 0), .init(color: .black, location: 0.12),
            .init(color: .black, location: 0.8), .init(color: .clear, location: 1),
        ], startPoint: .top, endPoint: .bottom)
    }
}
