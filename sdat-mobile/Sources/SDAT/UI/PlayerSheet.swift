import AVKit
import SwiftUI

/// Full player. Swipe left (or tap the queue button) for the queue; the lyrics take the cover's place.
struct PlayerSheet: View {
    @Environment(Player.self) private var player
    @State private var page = 0

    var body: some View {
        // Read in body so Observation re-renders this view when either flag changes.
        let showLive = Live.shared.showSheet && Chrome.shared.showPlayer
        ZStack {
            CoverBackdrop(url: player.current?.album?.coverUrlLarge ?? player.current?.album?.coverUrl,
                          animated: player.isPlaying, bpm: player.current?.bpm)
                .ignoresSafeArea()
            TabView(selection: $page) {
                NowPlayingPage(showQueue: { withAnimation { page = 1 } }).tag(0)
                QueuePage().tag(1)
            }
            .tabViewStyle(.page(indexDisplayMode: .never))
            .ignoresSafeArea(edges: .bottom)
        }
        // Listen Together from the queue (or a join link opened while the player is up):
        // the root-level sheet can't present over this one, so present it from here.
        .sheet(isPresented: Binding(get: { showLive },
                                    set: { if !$0 { Live.shared.showSheet = false } })) { LiveSheet() }
        .sheet(item: Binding(get: { Chrome.shared.showPlayer ? Chrome.shared.playlistPickerTrack : nil },
                             set: { Chrome.shared.playlistPickerTrack = $0 })) { t in PlaylistPicker(track: t) }
        .sheet(item: Binding(get: { Chrome.shared.showPlayer ? Chrome.shared.joinPlaylistLink : nil },
                             set: { Chrome.shared.joinPlaylistLink = $0 })) { JoinPlaylistSheet(link: $0.url.absoluteString) }
        .toastOverlay(Chrome.shared.toast)
        .presentationDragIndicator(.visible)
        .presentationBackground(Color(.systemBackground))
    }
}

private struct NowPlayingPage: View {
    @Environment(Player.self) private var player
    @Environment(Preferences.self) private var prefs
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let showQueue: () -> Void
    @State private var forward = true
    @State private var nextTap = 0
    @State private var prevTap = 0
    @State private var showLyrics = false

    private var slide: AnyTransition {
        .asymmetric(insertion: .move(edge: forward ? .trailing : .leading).combined(with: .opacity),
                    removal: .move(edge: forward ? .leading : .trailing).combined(with: .opacity))
    }

    var body: some View {
        VStack(spacing: 0) {
            source.opacity(bleeds ? 0 : 1)
            Spacer(minLength: 16)
            ZStack {
                if showLyrics, let id = player.current?.id {
                    LyricsView(id: id).id(id).transition(.opacity)
                } else if bleeds {
                    Color.clear
                } else {
                    cover.transition(.opacity.combined(with: .scale(scale: 0.9)))
                }
            }
            Spacer(minLength: 16)
            titleRow
            Scrubber()
                .overlay(alignment: .bottom) { quality }
                .padding(.top, 12)
            transport.padding(.top, 14)
            actions.padding(.top, 26)
        }
        .foregroundStyle(Color.primary)
        .padding(.horizontal, 24)
        .padding(.top, 22)
        .padding(.bottom, 8)
        .background(alignment: .top) {
            if bleeds { animatedCover.transition(.opacity) }
        }
        .animation(.smooth(duration: 0.5), value: bleeds)
        .onChange(of: player.current?.id) { forward = true }
        .task(id: player.current?.id) {
            if let id = player.current?.id { await Favs.shared.check(id) }
        }
    }

    /// An animated cover fills the top of the player instead of sitting in a frame.
    private var bleeds: Bool { !showLyrics && !reduceMotion && player.current?.album?.coverVideoUrl != nil }

    private var animatedCover: some View {
        let album = player.current?.album
        return Cover(url: album?.coverUrlLarge ?? album?.coverUrl, video: album?.coverVideoUrl, radius: 0)
            .scaleEffect(1.16, anchor: .top)
            .mask(alignment: .top) {
                LinearGradient(stops: [.init(color: .black, location: 0.72), .init(color: .clear, location: 1)], startPoint: .top, endPoint: .bottom)
                    .scaleEffect(1.16, anchor: .top)
            }
            .id(album?.id)
            .transition(.opacity)
            .accessibilityHidden(true)
    }

    private var source: some View {
        VStack(spacing: 1) {
            Text("Playing from").font(.caption).foregroundStyle(Color.primary.opacity(0.65))
            Text(player.sourceTitle ?? "").font(.footnote.weight(.semibold)).lineLimit(1)
        }
        // Kept in place without a source, so the cover sits at the same height for every track.
        .opacity(player.sourceTitle == nil ? 0 : 1)
        .accessibilityElement(children: .combine)
        .accessibilityHidden(player.sourceTitle == nil)
    }

    private var cover: some View {
        ZStack {
            Cover(url: player.current?.album?.coverUrlLarge ?? player.current?.album?.coverUrl,
                  video: player.current?.album?.coverVideoUrl, radius: 14)
                // A dark cover would melt into the page without an edge.
                .overlay { RoundedRectangle(cornerRadius: 14).strokeBorder(Color.primary.opacity(0.1), lineWidth: 1) }
                .shadow(color: .black.opacity(0.35), radius: 24, y: 14)
                .id(player.current?.id)
                .transition(slide)
        }
        .animation(.spring(duration: 0.4, bounce: 0.2), value: player.current?.id)
        .scaleEffect(player.isPlaying ? 1 : 0.94)
        .animation(.spring(duration: 0.45, bounce: 0.25), value: player.isPlaying)
    }

    private var titleRow: some View {
        let track = player.current
        let fav = track.flatMap { Favs.shared.known($0.id) } ?? false
        return HStack(spacing: 10) {
            if showLyrics {
                Cover(url: track?.album?.coverUrl, size: 48, radius: 8)
                    .transition(.scale(scale: 0.5).combined(with: .opacity))
            }
            ZStack(alignment: .leading) {
                VStack(alignment: .leading, spacing: 2) {
                    link(track?.displayTitle, to: track?.album.map { .album($0.id) }, hint: "Opens the album")
                        .font(.title2.bold())
                    HStack(spacing: 6) {
                        if player.origin == .downloaded {
                            Image(systemName: "arrow.down.circle.fill").font(.footnote)
                                .accessibilityLabel("Playing downloaded copy")
                        }
                        link(track?.artistLine, to: track?.artists.first.map { .artist($0.id) }, hint: "Opens the artist")
                            .font(.title3)
                    }
                    .foregroundStyle(Color.primary.opacity(0.7))
                }
                .id(track?.id)
                .transition(slide)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .animation(.spring(duration: 0.4, bounce: 0.2), value: track?.id)
            GlassEffectContainer(spacing: 8) {
                HStack(spacing: 8) {
                    Button { if let id = track?.id { Favs.shared.toggle(id) } } label: {
                        Image(systemName: fav ? "star.fill" : "star").contentTransition(.symbolEffect(.replace))
                            .font(.body.weight(.semibold))
                            .frame(width: 40, height: 40).contentShape(.circle)
                    }
                    .glassEffect(.regular.interactive(), in: .circle)
                    .accessibilityLabel(fav ? "Unfavourite" : "Favourite")
                    Menu {
                        if let t = track {
                            ShareLink(item: URL(string: "https://tidal.com/track/\(t.id)")!) {
                                Label("Share", systemImage: "square.and.arrow.up")
                            }
                            Divider()
                            TrackMenu(track: t)
                        }
                        SendToMenu()
                    } label: {
                        Image(systemName: "ellipsis").font(.body.weight(.semibold))
                            .frame(width: 40, height: 40).contentShape(.circle)
                    }
                    .glassEffect(.regular.interactive(), in: .circle)
                    .accessibilityLabel("More")
                }
            }
        }
        .buttonStyle(.plain)
    }

    private func link(_ text: String?, to route: Route?, hint: String) -> some View {
        Button {
            guard let route else { return }
            Chrome.shared.showPlayer = false
            Chrome.shared.push(route)
        } label: { Text(text ?? "").lineLimit(1).contentShape(.rect) }
            .accessibilityHint(route == nil ? "" : hint)
    }

    private var quality: some View {
        QualityMenu {
            let q = player.shownDelivery ?? .stereo(prefs.streamingQuality)
            HStack(spacing: 5) {
                Text(q.badgeText).font(.caption.weight(.semibold)).lineLimit(1).fixedSize()
                Image(systemName: "chevron.up.chevron.down").font(.caption2.weight(.semibold)).opacity(0.6)
            }
            .foregroundStyle(Color.primary.opacity(0.85))
            .frame(minWidth: 44, minHeight: Scrubber.timesHeight)
            .contentShape(.rect)
            .animation(.smooth, value: q)
        }
    }

    private var transport: some View {
        // Out of reach of the peer: the transport is struck through in red.
        let offline = Live.shared.peerOffline
        return HStack(spacing: 0) {
            Button {
                prevTap += 1
                if !Live.shared.guestRefuses() {
                    let before = player.current?.id
                    player.previous()
                    if player.current?.id != before { forward = false }
                }
            } label: {
                Image(systemName: "backward.fill").font(.system(size: 34))
                    .symbolEffect(.wiggle.left, value: prevTap)
                    .frame(width: 72, height: 64).contentShape(.rect)
            }
            .opacity(Live.shared.isGuest || offline ? 0.4 : 1)
            .slashed(offline, width: 3)
            .sensoryFeedback(.impact(weight: .light), trigger: prevTap)
            .accessibilityLabel("Previous")
            Spacer()
            Button { Live.shared.userToggle() } label: {
                Group {
                    if player.waiting { ProgressView().controlSize(.large).tint(.primary) } else {
                        Image(systemName: player.isPlaying ? "pause.fill" : "play.fill").font(.system(size: 50))
                            .contentTransition(.symbolEffect(.replace))
                    }
                }
                .frame(width: 72, height: 64).contentShape(.rect)
            }
            .opacity(Live.shared.playbackLocked ? 0.4 : 1)
            .slashed(offline, width: 3)
            .accessibilityLabel(player.isPlaying ? "Pause" : "Play")
            Spacer()
            Button { forward = true; nextTap += 1; Live.shared.userNext() } label: {
                Image(systemName: "forward.fill").font(.system(size: 34))
                    .symbolEffect(.wiggle.right, value: nextTap)
                    .frame(width: 72, height: 64).contentShape(.rect)
            }
            .opacity(Live.shared.playbackLocked ? 0.4 : 1)
            .slashed(offline, width: 3)
            .sensoryFeedback(.impact(weight: .light), trigger: nextTap)
            .accessibilityLabel("Next")
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 22)
    }

    private var actions: some View {
        HStack(spacing: 0) {
            Button { withAnimation(.smooth(duration: 0.35)) { showLyrics.toggle() } } label: {
                Image(systemName: showLyrics ? "quote.bubble.fill" : "quote.bubble").font(.title3)
                    .contentTransition(.symbolEffect(.replace))
                    .frame(width: 44, height: 44).contentShape(.rect)
            }
            .accessibilityLabel("Lyrics")
            .accessibilityAddTraits(showLyrics ? .isSelected : [])
            .frame(maxWidth: .infinity)
            RoutePicker().frame(width: 44, height: 44).frame(maxWidth: .infinity)
            LiveButton(tint: .primary).frame(maxWidth: .infinity)
            Button(action: showQueue) {
                Image(systemName: "list.bullet").font(.title3)
                    .frame(width: 44, height: 44).contentShape(.rect)
            }
            .accessibilityLabel("Queue")
            .frame(maxWidth: .infinity)
        }
        .buttonStyle(.plain)
        .padding(.vertical, 4)
        .glassEffect(.regular, in: .capsule)
    }
}

/// The system AirPlay picker, in the player's text colour instead of the system blue.
private struct RoutePicker: UIViewRepresentable {
    func makeUIView(context: Context) -> AVRoutePickerView {
        let view = AVRoutePickerView()
        view.prioritizesVideoDevices = false
        view.tintColor = .label
        view.activeTintColor = .label
        return view
    }

    func updateUIView(_ uiView: AVRoutePickerView, context: Context) {}
}

/// Seek bar and times. Its own view so the 4 Hz position ticks re-render only this,
/// not the whole page. Not a `Slider`: it sometimes never reported the end of a drag
/// (inside the paging `TabView`, with its range updated by the player), which left the
/// thumb frozen where it was let go and never seeked. A `@GestureState` resets on both
/// end and cancel, so every release seeks once.
private struct Scrubber: View {
    @Environment(Player.self) private var player
    /// Where the finger is while dragging.
    @State private var scrub: Double?
    /// The track length when the drag began, so the bar does not rescale under the finger.
    @State private var dragLength: Double?
    @GestureState private var dragging = false
    /// Tall enough for the quality menu, which the page lays over the middle of the times.
    static let timesHeight: CGFloat = 44

    var body: some View {
        let length = dragLength ?? max(player.duration, 1)
        let shown = min(max(scrub ?? player.position, 0), length)
        let locked = Live.shared.playbackLocked
        VStack(spacing: 0) {
            GeometryReader { geo in
                let width = max(geo.size.width, 1)
                let x = CGFloat(shown / length) * width
                ZStack(alignment: .leading) {
                    Rectangle().fill(Color.primary.opacity(0.2))
                    Rectangle().fill(Color.primary.opacity(dragging ? 1 : 0.85)).frame(width: x)
                }
                .frame(height: dragging ? 13 : 7)
                .clipShape(.capsule)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .contentShape(.rect)
                .gesture(
                    DragGesture(minimumDistance: 0)
                        .updating($dragging) { _, state, _ in state = true }
                        .onChanged { v in
                            let l = dragLength ?? max(player.duration, 1)
                            dragLength = l
                            scrub = Double(min(max(v.location.x / width, 0), 1)) * l
                        }
                        .onEnded { _ in release() }
                )
            }
            .frame(height: 28)
            .animation(.spring(duration: 0.2), value: dragging)
            .allowsHitTesting(!locked)
            .opacity(locked ? 0.4 : 1)
            .accessibilityElement()
            .accessibilityLabel("Position")
            .accessibilityValue(Fmt.time(shown))
            .accessibilityAdjustableAction { direction in
                guard !locked else { return }
                switch direction {
                case .increment: seek(to: min(player.position + 15, length))
                case .decrement: seek(to: max(player.position - 15, 0))
                @unknown default: break
                }
            }
            HStack {
                Text(Fmt.time(shown))
                Spacer()
                Text("-" + Fmt.time(max(0, player.duration - shown)))
            }
            .font(.caption.monospacedDigit()).foregroundStyle(Color.primary.opacity(0.7))
            .frame(height: Self.timesHeight)
            // The row is taller than its text: pull it up to the bar.
            .padding(.top, -10)
        }
        // Also runs when the drag is cancelled, where `onEnded` does not.
        .onChange(of: dragging) { _, now in if !now { release() } }
        .onChange(of: player.current?.id) {
            scrub = nil
            dragLength = nil
        }
    }

    private func release() {
        dragLength = nil
        guard let s = scrub else { return }
        scrub = nil
        seek(to: s)
    }

    private func seek(to secs: Double) { Live.shared.seekPlayback(to: secs) }
}

private struct QueuePage: View {
    @Environment(Player.self) private var player

    private var repeatLabel: String {
        switch player.repeatMode {
        case .off: "Repeat: Off"
        case .all: "Repeat: All"
        case .one: "Repeat: One"
        }
    }

    var body: some View {
        NavigationStack {
            List {
                modes
                    .listRowInsets(EdgeInsets()).listRowBackground(Color.clear).listRowSeparator(.hidden)
                if let t = player.current {
                    Section("Now Playing") { TrackRow(track: t).listRowBackground(Color.primary.opacity(0.09)) }
                }
                if Live.shared.isGuest {
                    // Guests follow the host's queue; the header opens the session sheet.
                    Section {
                        let editable = Live.shared.canEditShownQueue
                        ForEach(Array(Live.shared.upNext.enumerated()), id: \.element.id) { i, row in
                            removable(row.track, remove: editable ? { Live.shared.userRemove(at: [i]) } : nil) {
                                TrackRow(track: row.track).trackMenu(row.track)
                            }
                        }
                        .onMove(perform: editable ? { (from: IndexSet, to: Int) in Live.shared.userMove(from: from, to: to) } : nil)
                        .listRowBackground(Color.primary.opacity(0.06))
                    } header: {
                        Button { Live.shared.showSheet = true } label: {
                            Label("Playing from Listen Together", systemImage: "dot.radiowaves.left.and.right")
                                .foregroundStyle(Color.primary)
                        }
                    }
                } else if !player.userQueue.isEmpty {
                    Section("Next in Queue") {
                        ForEach(queueRows(player.userQueue), id: \.key) { i, _, t in
                            removable(t, remove: { player.removeUserQueue(at: [i]) }) {
                                Button { player.jump(toUser: i) } label: { TrackRow(track: t) }
                                    .buttonStyle(.plain)
                                    .trackMenu(t)
                            }
                        }
                        .onMove { player.moveUserQueue(from: $0, to: $1) }
                        .listRowBackground(Color.primary.opacity(0.06))
                    }
                }
                if !Live.shared.isGuest {
                Section(player.sourceTitle.map { "Playing from \($0)" } ?? "Up Next") {
                    ForEach(queueRows(player.upNext), id: \.key) { i, _, t in
                        removable(t, remove: { player.removeUpNext(at: [i]) }) {
                            Button { player.jump(toUpNext: i) } label: { TrackRow(track: t) }
                                .buttonStyle(.plain)
                                .trackMenu(t)
                        }
                    }
                    .onMove { player.moveUpNext(from: $0, to: $1) }
                    .listRowBackground(Color.primary.opacity(0.06))
                }
                }
            }
            .scrollContentBackground(.hidden)
            .contentMargins(.top, 8, for: .scrollContent)
            .contentMargins(.bottom, 24, for: .scrollContent)
            .environment(\.editMode, .constant(.active))
            .navigationTitle("Queue")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    LiveButton(tint: Live.shared.active ? Color.primary : Color.primary.opacity(0.7))
                }
            }
            // Calms the halo behind the rows and keeps its colour.
            .background { Color(.systemBackground).opacity(0.3).ignoresSafeArea() }
        }
    }

    /// The row with a quiet remove button, in place of the edit mode's red ones down the whole list.
    private func removable(_ track: Track, remove: (() -> Void)?, @ViewBuilder row: () -> some View) -> some View {
        HStack(spacing: 4) {
            row()
            if let remove {
                Button { withAnimation { remove() } } label: {
                    Image(systemName: "minus.circle").foregroundStyle(.secondary)
                        .frame(width: 40, height: 44).contentShape(.rect)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Remove \(track.displayTitle) from the queue")
            }
        }
    }

    private var modes: some View {
        HStack(spacing: 10) {
            mode("Shuffle", "shuffle", on: player.shuffle, label: player.shuffle ? "Shuffle: On" : "Shuffle: Off") {
                player.setShuffle(!player.shuffle)
            }
            mode("Repeat", player.repeatMode == .one ? "repeat.1" : "repeat", on: player.repeatMode != .off, label: repeatLabel) {
                player.cycleRepeat()
            }
        }
    }

    private func mode(_ title: String, _ symbol: String, on: Bool, label: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 8) {
                Image(systemName: symbol).contentTransition(.symbolEffect(.replace))
                Text(title)
            }
                .font(.subheadline.weight(.semibold))
                .frame(maxWidth: .infinity, minHeight: 44)
                .foregroundStyle(on ? Color(.systemBackground) : Color.primary)
                .background(Color.primary.opacity(on ? 0.9 : 0.1), in: .capsule)
                .contentShape(.capsule)
        }
        .buttonStyle(.plain)
        .animation(.smooth(duration: 0.2), value: on)
        .accessibilityLabel(label)
    }
}

/// Stable row identity for the queue List: track id + occurrence number. Using the array
/// offset as id made every row below a moved one "change identity" mid-drag, so SwiftUI
/// re-diffed the rows under the drag (overlapping text, gaps, detached row backgrounds).
func queueRows<C: Collection>(_ tracks: C) -> [(offset: Int, key: String, track: Track)] where C.Element == Track {
    var seen: [String: Int] = [:]
    return tracks.enumerated().map { i, t in
        let key = "\(t.id)"
        let n = seen[key, default: 0]; seen[key] = n + 1
        return (i, "\(key)#\(n)", t)
    }
}
