import AVKit
import SwiftUI

/// Full player. Swipe left (or tap the queue button) for the queue.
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
    let showQueue: () -> Void
    @State private var forward = true
    @State private var nextTap = 0
    @State private var prevTap = 0

    private var slide: AnyTransition {
        .asymmetric(insertion: .move(edge: forward ? .trailing : .leading).combined(with: .opacity),
                    removal: .move(edge: forward ? .leading : .trailing).combined(with: .opacity))
    }

    var body: some View {
        let fav = player.current.flatMap { Favs.shared.known($0.id) } ?? false
        VStack(spacing: 0) {
            Spacer(minLength: 0)
            ZStack {
                Cover(url: player.current?.album?.coverUrlLarge ?? player.current?.album?.coverUrl, radius: 16)
                    .shadow(color: .black.opacity(0.45), radius: 28, y: 14)
                    .id(player.current?.id)
                    .transition(slide)
            }
            .animation(.spring(duration: 0.4, bounce: 0.2), value: player.current?.id)
            .scaleEffect(player.isPlaying ? 1 : 0.88)
            .animation(.spring(duration: 0.45, bounce: 0.25), value: player.isPlaying)
            Spacer(minLength: 0)

            HStack(spacing: 0) {
                ZStack(alignment: .leading) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(player.current?.displayTitle ?? "").font(.title3.bold()).lineLimit(1)
                        HStack(spacing: 6) {
                            if player.origin == .downloaded {
                                Image(systemName: "arrow.down.circle.fill").font(.footnote)
                                    .foregroundStyle(Color.primary.opacity(0.65))
                                    .accessibilityLabel("Playing downloaded copy")
                            }
                            Text(player.current?.artistLine ?? "").foregroundStyle(Color.primary.opacity(0.65)).lineLimit(1)
                        }
                    }
                    .id(player.current?.id)
                    .transition(slide)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .animation(.spring(duration: 0.4, bounce: 0.2), value: player.current?.id)
                Button { if let id = player.current?.id { Favs.shared.toggle(id) } } label: {
                    Image(systemName: fav ? "star.fill" : "star").font(.title3)
                        .frame(width: 44, height: 44).contentShape(.rect)
                }
                .accessibilityLabel(fav ? "Unfavourite" : "Favourite")
                Menu {
                    if let t = player.current {
                        ShareLink(item: URL(string: "https://tidal.com/track/\(t.id)")!) {
                            Label("Share", systemImage: "square.and.arrow.up")
                        }
                        Divider()
                        TrackMenu(track: t)
                    }
                    SendToMenu()
                } label: {
                    Image(systemName: "ellipsis").font(.title3)
                        .frame(width: 44, height: 44).contentShape(.rect)
                }
                .accessibilityLabel("More")
            }
            .foregroundStyle(Color.primary)
            .buttonStyle(.plain)
            .padding(.top, 24)

            Scrubber().padding(.top, 14)

            QualityMenu(selection: Binding(
                get: { prefs.streamingQuality },
                set: { prefs.streamingQuality = $0; player.reloadQuality() }
            )) {
                let q = player.shownDelivery ?? .stereo(prefs.streamingQuality)
                HStack(spacing: 8) {
                    if case .stereo(let tier) = q { QualityLogo(quality: tier, height: 16) }
                    Text(q.badgeText).font(.caption.weight(.semibold)).foregroundStyle(Color.primary.opacity(0.7))
                        .lineLimit(1).fixedSize()
                    Image(systemName: "chevron.up.chevron.down").font(.caption2.weight(.semibold)).foregroundStyle(Color.primary.opacity(0.5))
                }
                .frame(minHeight: 44)
                .contentShape(.rect)
                .animation(.smooth, value: q)
            }
            .foregroundStyle(Color.primary)
            .padding(.top, 2)

            // Out of reach of the peer: the transport is struck through in red.
            let offline = Live.shared.peerOffline
            HStack(spacing: 46) {
                Button {
                    prevTap += 1
                    if !Live.shared.guestRefuses() {
                        let before = player.current?.id
                        player.previous()
                        if player.current?.id != before { forward = false }
                    }
                } label: {
                    Image(systemName: "backward.fill").font(.system(size: 30))
                        .symbolEffect(.wiggle.left, value: prevTap)
                }
                .opacity(Live.shared.isGuest || offline ? 0.4 : 1)
                .slashed(offline, width: 3)
                .sensoryFeedback(.impact(weight: .light), trigger: prevTap)
                .accessibilityLabel("Previous")
                Button { Live.shared.userToggle() } label: {
                    Group {
                        if player.waiting { ProgressView().controlSize(.large).tint(.primary) } else {
                            Image(systemName: player.isPlaying ? "pause.fill" : "play.fill").font(.system(size: 46))
                                .contentTransition(.symbolEffect(.replace))
                        }
                    }
                    .frame(width: 64, height: 64)
                }
                .opacity(Live.shared.playbackLocked ? 0.4 : 1)
                .slashed(offline, width: 3)
                .accessibilityLabel(player.isPlaying ? "Pause" : "Play")
                Button { forward = true; nextTap += 1; Live.shared.userNext() } label: {
                    Image(systemName: "forward.fill").font(.system(size: 30))
                        .symbolEffect(.wiggle.right, value: nextTap)
                }
                .opacity(Live.shared.playbackLocked ? 0.4 : 1)
                .slashed(offline, width: 3)
                .sensoryFeedback(.impact(weight: .light), trigger: nextTap)
                .accessibilityLabel("Next")
            }
            .foregroundStyle(Color.primary)
            .buttonStyle(.plain)
            .padding(.top, 20)

            HStack {
                RoutePicker().frame(width: 44, height: 44)
                Spacer()
                LiveButton(tint: Live.shared.active ? Color.primary : Color.primary.opacity(0.85))
                Spacer()
                Button(action: showQueue) {
                    Image(systemName: "list.bullet").font(.title3)
                        .frame(width: 44, height: 44).contentShape(.rect)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Queue")
            }
            .foregroundStyle(Color.primary.opacity(0.85))
            .padding(.top, 16)
        }
        .padding(.horizontal, 24)
        .padding(.top, 24)
        .padding(.bottom, 12)
        .onChange(of: player.current?.id) { forward = true }
        .task(id: player.current?.id) {
            if let id = player.current?.id { await Favs.shared.check(id) }
        }
    }
}

/// The system AirPlay picker, in the player's white instead of the system blue.
private struct RoutePicker: UIViewRepresentable {
    func makeUIView(context: Context) -> AVRoutePickerView {
        let view = AVRoutePickerView()
        view.prioritizesVideoDevices = false
        view.tintColor = UIColor.label.withAlphaComponent(0.85)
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

    var body: some View {
        let length = dragLength ?? max(player.duration, 1)
        let shown = min(max(scrub ?? player.position, 0), length)
        let locked = Live.shared.playbackLocked
        VStack(spacing: 4) {
            GeometryReader { geo in
                let width = max(geo.size.width, 1)
                let x = CGFloat(shown / length) * width
                let knob: CGFloat = dragging ? 20 : 12
                ZStack(alignment: .leading) {
                    Capsule().fill(Color.primary.opacity(0.2)).frame(height: 4)
                    Capsule().fill(Color.primary).frame(width: x, height: 4)
                    Circle().fill(Color.primary).frame(width: knob, height: knob).offset(x: x - knob / 2)
                }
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
            .font(.caption.monospacedDigit()).foregroundStyle(Color.primary.opacity(0.6))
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

    private func seek(to secs: Double) {
        // Guests with control ask the host to seek everyone.
        if !Live.shared.userSeek(secs) { player.seek(to: secs) }
    }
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
                if let t = player.current {
                    Section("Now Playing") { TrackRow(track: t).listRowBackground(Color.primary.opacity(0.06)) }
                }
                if Live.shared.isGuest {
                    // Guests follow the host's queue; the header opens the session sheet.
                    Section {
                        let editable = Live.shared.canEditShownQueue
                        ForEach(Live.shared.upNext) { row in
                            TrackRow(track: row.track).trackMenu(row.track)
                        }
                        .onMove(perform: editable ? { (from: IndexSet, to: Int) in Live.shared.userMove(from: from, to: to) } : nil)
                        .onDelete(perform: editable ? { (offsets: IndexSet) in Live.shared.userRemove(at: offsets) } : nil)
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
                            Button { player.jump(toUser: i) } label: { TrackRow(track: t) }
                                .buttonStyle(.plain)
                                .trackMenu(t)
                        }
                        .onMove { player.moveUserQueue(from: $0, to: $1) }
                        .onDelete { player.removeUserQueue(at: $0) }
                        .listRowBackground(Color.primary.opacity(0.06))
                    }
                }
                if !Live.shared.isGuest {
                Section(player.sourceTitle.map { "Playing from \($0)" } ?? "Up Next") {
                    ForEach(queueRows(player.upNext), id: \.key) { i, _, t in
                        Button { player.jump(toUpNext: i) } label: { TrackRow(track: t) }
                            .buttonStyle(.plain)
                            .trackMenu(t)
                    }
                    .onMove { player.moveUpNext(from: $0, to: $1) }
                    .onDelete { player.removeUpNext(at: $0) }
                    .listRowBackground(Color.primary.opacity(0.06))
                }
                }
            }
            .scrollContentBackground(.hidden)
            .contentMargins(.bottom, 24, for: .scrollContent)
            .environment(\.editMode, .constant(.active))
            .navigationTitle("Queue")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    LiveButton(tint: Live.shared.active ? Color.primary : Color.primary.opacity(0.45))
                }
                ToolbarItemGroup(placement: .topBarTrailing) {
                    Button { player.setShuffle(!player.shuffle) } label: {
                        Image(systemName: "shuffle").foregroundStyle(player.shuffle ? Color.primary : Color.primary.opacity(0.45))
                    }
                    .accessibilityLabel(player.shuffle ? "Shuffle: On" : "Shuffle: Off")
                    Button { player.cycleRepeat() } label: {
                        Image(systemName: player.repeatMode == .one ? "repeat.1" : "repeat")
                            .foregroundStyle(player.repeatMode == .off ? Color.primary.opacity(0.45) : Color.primary)
                    }
                    .accessibilityLabel(repeatLabel)
                }
            }
            .background { ZStack { Color(.systemBackground).opacity(0.55); Rectangle().fill(.ultraThinMaterial).opacity(0.9) }.ignoresSafeArea() }
        }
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
