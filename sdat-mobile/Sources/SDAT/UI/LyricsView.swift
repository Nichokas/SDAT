import SwiftUI

/// The playing track's lyrics, in the player where the cover was. Give it the track's id as identity:
/// a new track starts from its own loading state.
struct LyricsView: View {
    let id: String
    @State private var state: LoadState = .loading
    @State private var attempt = 0

    private enum LoadState {
        case loading, loaded(Lyrics?), failed(String)
    }

    var body: some View {
        Group {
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
        .task(id: attempt) { await load() }
    }

    private func load() async {
        if let known = LyricsCache.recent.first(where: { $0.id == id }) { state = .loaded(known.lyrics); return }
        do {
            let found = try await lyrics(trackId: id)
            LyricsCache.add(id, found)
            state = .loaded(found)
        } catch { state = .failed(friendlyMessage(error)) }
    }

    private var skeleton: some View {
        VStack(alignment: .leading, spacing: 22) {
            ForEach([240, 290, 180, 260, 210] as [CGFloat], id: \.self) { Skeleton(width: $0, height: 24, radius: 8) }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityLabel("Loading lyrics")
    }

    private func plain(_ text: String) -> some View {
        ScrollView {
            Text(text).font(.title3.weight(.semibold)).lineSpacing(8)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 28)
        }
        .scrollIndicators(.hidden)
        .mask { EdgeFade() }
    }
}

@MainActor private enum LyricsCache {
    static var recent: [(id: String, lyrics: Lyrics?)] = []
    static func add(_ id: String, _ lyrics: Lyrics?) {
        recent = [(id, lyrics)] + recent.filter { $0.id != id }.prefix(19)
    }
}

/// Follows playback; a tap on a line seeks to it, and scrolling by hand stops the following for a while.
private struct SyncedLyrics: View {
    let lines: [LyricLine]
    @Environment(Player.self) private var player
    @State private var active: Int?
    @State private var browsingUntil = Date.distantPast

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    ForEach(lines.indices, id: \.self) { i in line(i).id(i) }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 40)
            }
            .scrollIndicators(.hidden)
            .mask { EdgeFade() }
            .onScrollPhaseChange { _, phase in
                if phase == .interacting || phase == .decelerating { browsingUntil = .now + 4 }
            }
            .onChange(of: active) { _, line in
                guard let line, Date.now > browsingUntil else { return }
                withAnimation(.smooth(duration: 0.5)) { proxy.scrollTo(line, anchor: Self.anchor) }
            }
            .onAppear {
                active = Self.line(at: player.position, in: lines)
                if let active { proxy.scrollTo(active, anchor: Self.anchor) }
            }
        }
        .background { Clock(lines: lines, active: $active) }
    }

    private static let anchor = UnitPoint(x: 0, y: 0.3)

    /// The line being sung at `secs`; nil before the first.
    static func line(at secs: Double, in lines: [LyricLine]) -> Int? {
        // Positions arrive four times a second: half a tick ahead is closest on average.
        lines.lastIndex { $0.startSecs <= secs + 0.125 }
    }

    private func line(_ i: Int) -> some View {
        let on = i == active
        let text = lines[i].text
        return Button {
            browsingUntil = .distantPast
            Live.shared.seekPlayback(to: lines[i].startSecs)
        } label: {
            Text(text.isEmpty ? "♪" : text)
                .font(.title.bold())
                .multilineTextAlignment(.leading)
                .foregroundStyle(Color.primary.opacity(on ? 1 : 0.38))
                .scaleEffect(on ? 1 : 0.96, anchor: .leading)
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .disabled(Live.shared.playbackLocked)
        .animation(.smooth(duration: 0.35), value: on)
        .accessibilityLabel(text.isEmpty ? "Instrumental" : text)
        .accessibilityAddTraits(on ? .isSelected : [])
    }

    /// Reads the position ticks, so they re-render this and not every line.
    private struct Clock: View {
        let lines: [LyricLine]
        @Binding var active: Int?
        @Environment(Player.self) private var player

        var body: some View {
            Color.clear.onChange(of: player.position) { _, secs in
                let now = SyncedLyrics.line(at: secs, in: lines)
                if now != active { active = now }
            }
        }
    }
}

/// Lets scrolled text fade out at both ends instead of being cut.
private struct EdgeFade: View {
    var body: some View {
        LinearGradient(stops: [
            .init(color: .clear, location: 0), .init(color: .black, location: 0.1),
            .init(color: .black, location: 0.86), .init(color: .clear, location: 1),
        ], startPoint: .top, endPoint: .bottom)
    }
}
