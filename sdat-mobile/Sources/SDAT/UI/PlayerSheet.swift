import AVKit
import SwiftUI

/// Full player. The lyrics and the queue open in the cover's place, and the cover moves beside the title.
struct PlayerSheet: View {
    @Environment(Player.self) private var player

    var body: some View {
        // Read in body so Observation re-renders this view when either flag changes.
        let showLive = Live.shared.showSheet && Chrome.shared.showPlayer
        ZStack {
            CoverBackdrop(url: player.current?.album?.coverUrlLarge ?? player.current?.album?.coverUrl,
                          animated: player.isPlaying, bpm: player.current?.bpm)
                .ignoresSafeArea()
            NowPlayingPage()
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

/// What the middle of the player shows instead of the cover.
private enum Panel { case lyrics, queue }

/// Where the cover can be: over the middle of the player or beside the title.
private struct CoverSlots: PreferenceKey {
    enum Slot { case stage, title }
    static let defaultValue: [Slot: Anchor<CGRect>] = [:]
    static func reduce(value: inout [Slot: Anchor<CGRect>], nextValue: () -> [Slot: Anchor<CGRect>]) {
        value.merge(nextValue()) { $1 }
    }
}

private struct NowPlayingPage: View {
    @Environment(Player.self) private var player
    @Environment(Preferences.self) private var prefs
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var forward = true
    @State private var nextTap = 0
    @State private var prevTap = 0
    @State private var panel: Panel?

    private static let morph = Animation.spring(duration: 0.5, bounce: 0.12)

    private func show(_ next: Panel?) { withAnimation(Self.morph) { panel = next } }

    private var slide: AnyTransition {
        .asymmetric(insertion: .move(edge: forward ? .trailing : .leading).combined(with: .opacity),
                    removal: .move(edge: forward ? .leading : .trailing).combined(with: .opacity))
    }

    var body: some View {
        VStack(spacing: 0) {
            source.opacity(bleeds ? 0 : 1)
            stage.padding(.vertical, 16)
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
        .backgroundPreferenceValue(CoverSlots.self) { slots in
            GeometryReader { geo in
                // The panel is behind the cover, which uncovers it on its way to the title.
                if let stage = slots[.stage].map({ geo[$0] }) {
                    panelContent
                        .frame(width: stage.width, height: stage.height)
                        .position(x: stage.midX, y: stage.midY)
                }
                // One view for every place, so an animated cover keeps playing on the way.
                cover(in: coverFrame(slots, geo)).allowsHitTesting(false)
            }
        }
        .animation(Self.morph, value: bleeds)
        .onChange(of: player.current?.id) { forward = true }
        .task(id: player.current?.id) {
            if let id = player.current?.id { await Favs.shared.check(id) }
        }
        .task(id: player.current?.id) {
            if let id = player.current?.id { await LyricsCache.preload(id) }
        }
    }

    /// An animated cover fills the top of the player instead of sitting in a frame.
    private var bleeds: Bool { panel == nil && !reduceMotion && player.current?.album?.coverVideoUrl != nil }

    /// The room for the cover or the panel, which are drawn behind the page.
    private var stage: some View {
        Color.clear
            .anchorPreference(key: CoverSlots.self, value: .bounds) { [.stage: $0] }
            .contentShape(.rect)
            .gesture(SwipeLeft { show(.queue) })
            .allowsHitTesting(panel == nil)
    }

    private var panelContent: some View {
        ZStack {
            switch panel {
            case .lyrics: if let id = player.current?.id { LyricsView(id: id).transition(.blurReplace) }
            case .queue: QueuePanel().transition(.blurReplace)
            case nil: EmptyView()
            }
        }
    }

    private func coverFrame(_ slots: [CoverSlots.Slot: Anchor<CGRect>], _ geo: GeometryProxy) -> CGRect {
        if bleeds { return CGRect(x: -0.08 * geo.size.width, y: 0, width: 1.16 * geo.size.width, height: 1.16 * geo.size.width) }
        guard let slot = slots[panel == nil ? .stage : .title] else { return .zero }
        let r = geo[slot], side = min(r.width, r.height)
        return CGRect(x: r.midX - side / 2, y: r.midY - side / 2, width: side, height: side)
    }

    private func cover(in frame: CGRect) -> some View {
        let track = player.current, album = track?.album
        let small = panel != nil
        let radius: CGFloat = bleeds ? 0 : small ? 8 : 14
        return ZStack {
            Cover(url: album?.coverUrlLarge ?? album?.coverUrl, video: album?.coverVideoUrl, radius: radius)
                .mask {
                    LinearGradient(stops: [.init(color: .black, location: 0.72), .init(color: .black.opacity(bleeds ? 0 : 1), location: 1)],
                                   startPoint: .top, endPoint: .bottom)
                }
                // A dark cover would melt into the page without an edge.
                .overlay { RoundedRectangle(cornerRadius: radius).strokeBorder(Color.primary.opacity(bleeds ? 0 : 0.1), lineWidth: 1) }
                .shadow(color: .black.opacity(bleeds ? 0 : small ? 0.2 : 0.35), radius: small ? 5 : 24, y: small ? 2 : 14)
                // Tracks that share an animated cover keep it playing.
                .id(album?.coverVideoUrl == nil ? track?.id : album?.id)
                .transition(slide)
        }
        .animation(.spring(duration: 0.4, bounce: 0.2), value: track?.id)
        .scaleEffect(player.isPlaying || small || bleeds ? 1 : 0.94)
        .animation(.spring(duration: 0.45, bounce: 0.25), value: player.isPlaying)
        .frame(width: frame.width, height: frame.height)
        .position(x: frame.midX, y: frame.midY)
        .transaction { if reduceMotion { $0.animation = nil } }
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

    private var titleRow: some View {
        let track = player.current
        let fav = track.flatMap { Favs.shared.known($0.id) } ?? false
        return HStack(spacing: 0) {
            // The cover itself is drawn behind the page.
            Button { show(nil) } label: { Color.clear.contentShape(.rect) }
                .frame(width: panel == nil ? 0 : 52, height: 52)
                .anchorPreference(key: CoverSlots.self, value: .bounds) { [.title: $0] }
                .padding(.trailing, panel == nil ? 0 : 12)
                .accessibilityLabel("Show the cover")
                .accessibilityHidden(panel == nil)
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
            // Both lines make room for the small cover together.
            .geometryGroup()
            .animation(.spring(duration: 0.4, bounce: 0.2), value: track?.id)
            .padding(.trailing, 10)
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
        let live = Live.shared.active
        return HStack(spacing: 0) {
            IconToggle(symbol: "quote.bubble", label: "Lyrics", on: panel == .lyrics) { show(panel == .lyrics ? nil : .lyrics) }
                .frame(maxWidth: .infinity)
            RoutePicker().frame(width: 44, height: 44).frame(maxWidth: .infinity)
            LiveButton(tint: live ? Color(.systemBackground) : Color.primary.opacity(0.75))
                .background { IconToggle.Tile(on: live) }
                .frame(maxWidth: .infinity)
            IconToggle(symbol: "list.bullet", label: "Queue", on: panel == .queue) { show(panel == .queue ? nil : .queue) }
                .frame(maxWidth: .infinity)
        }
    }
}

/// A bare icon that sits on a filled tile while it is on.
private struct IconToggle: View {
    let symbol: String
    let label: String
    var value: String?
    let on: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: symbol).font(.title3)
                .contentTransition(.symbolEffect(.replace))
                .foregroundStyle(on ? Color(.systemBackground) : Color.primary.opacity(0.75))
                .frame(width: 44, height: 44)
                .background { Tile(on: on) }
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .animation(.smooth(duration: 0.2), value: on)
        .sensoryFeedback(.selection, trigger: on)
        .accessibilityLabel(label)
        .accessibilityValue(value ?? (on ? "On" : "Off"))
        .accessibilityAddTraits(.isToggle)
    }

    struct Tile: View {
        let on: Bool
        var body: some View {
            RoundedRectangle(cornerRadius: 10).fill(Color.primary.opacity(0.9))
                .frame(width: 42, height: 36)
                .opacity(on ? 1 : 0)
                .scaleEffect(on ? 1 : 0.8)
        }
    }
}

/// UIKit's swipe instead of a `DragGesture`, which would also take the drag down that closes the sheet.
private struct SwipeLeft: UIGestureRecognizerRepresentable {
    let action: () -> Void

    func makeUIGestureRecognizer(context: Context) -> UISwipeGestureRecognizer {
        let g = UISwipeGestureRecognizer()
        g.direction = .left
        return g
    }

    func handleUIGestureRecognizerAction(_ g: UISwipeGestureRecognizer, context: Context) {
        if g.state == .ended { action() }
    }
}

/// The system AirPlay picker, in the player's text colour instead of the system blue.
private struct RoutePicker: UIViewRepresentable {
    func makeUIView(context: Context) -> AVRoutePickerView {
        let view = AVRoutePickerView()
        view.prioritizesVideoDevices = false
        view.tintColor = .label.withAlphaComponent(0.75)
        view.activeTintColor = .label
        return view
    }

    func updateUIView(_ uiView: AVRoutePickerView, context: Context) {}
}

/// Seek bar and times. Its own view so the 4 Hz position ticks re-render only this,
/// not the whole page. Not a `Slider`: it sometimes never reported the end of a drag
/// (with its range updated by the player), which left the thumb frozen where it was let go
/// and never seeked. A `@GestureState` resets on both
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

private struct QueuePanel: View {
    @Environment(Player.self) private var player

    private var repeatValue: String {
        switch player.repeatMode {
        case .off: "Off"
        case .all: "All"
        case .one: "One"
        }
    }

    var body: some View {
        VStack(spacing: 4) {
            HStack(spacing: 6) {
                Text("Up Next").font(.title3.bold()).accessibilityAddTraits(.isHeader)
                Spacer()
                IconToggle(symbol: "shuffle", label: "Shuffle", on: player.shuffle) { player.setShuffle(!player.shuffle) }
                IconToggle(symbol: player.repeatMode == .one ? "repeat.1" : "repeat", label: "Repeat",
                           value: repeatValue, on: player.repeatMode != .off) { player.cycleRepeat() }
            }
            List {
                if Live.shared.isGuest { sessionQueue } else { ownQueue }
            }
            .listStyle(.plain)
            .scrollContentBackground(.hidden)
            .scrollIndicators(.hidden)
            .contentMargins(.bottom, 24, for: .scrollContent)
            .environment(\.editMode, .constant(.active))
            // The system insets the reorder handles from the edge: line them up with the header.
            .padding(.trailing, -16)
            .mask {
                LinearGradient(stops: [.init(color: .black, location: 0.86), .init(color: .clear, location: 1)], startPoint: .top, endPoint: .bottom)
            }
            .overlay { if isEmpty { Text("Nothing up next").foregroundStyle(.secondary) } }
        }
    }

    private var isEmpty: Bool {
        Live.shared.isGuest ? Live.shared.upNext.isEmpty : player.userQueue.isEmpty && player.upNext.isEmpty
    }

    /// Guests follow the host's queue; the header opens the session sheet.
    @ViewBuilder private var sessionQueue: some View {
        let editable = Live.shared.canEditShownQueue
        header {
            Button { Live.shared.showSheet = true } label: {
                Label("Playing from Listen Together", systemImage: "dot.radiowaves.left.and.right")
            }
            .buttonStyle(.plain)
        }
        ForEach(Array(Live.shared.upNext.enumerated()), id: \.element.id) { i, row in
            removable(row.track, remove: editable ? { Live.shared.userRemove(at: [i]) } : nil) {
                TrackRow(track: row.track).trackMenu(row.track)
            }
        }
        .onMove(perform: editable ? { (from: IndexSet, to: Int) in Live.shared.userMove(from: from, to: to) } : nil)
    }

    @ViewBuilder private var ownQueue: some View {
        if !player.userQueue.isEmpty {
            header { Text("Next in Queue") }
            ForEach(queueRows(player.userQueue), id: \.key) { i, _, t in
                removable(t, remove: { player.removeUserQueue(at: [i]) }) {
                    Button { player.jump(toUser: i) } label: { TrackRow(track: t) }
                        .buttonStyle(.plain)
                        .trackMenu(t)
                }
            }
            .onMove { player.moveUserQueue(from: $0, to: $1) }
            // The player's own header already names the source when nothing comes before it.
            if !player.upNext.isEmpty { header { Text(player.sourceTitle.map { "Next from \($0)" } ?? "Then") } }
        }
        ForEach(queueRows(player.upNext), id: \.key) { i, _, t in
            removable(t, remove: { player.removeUpNext(at: [i]) }) {
                Button { player.jump(toUpNext: i) } label: { TrackRow(track: t) }
                    .buttonStyle(.plain)
                    .trackMenu(t)
            }
        }
        .onMove { player.moveUpNext(from: $0, to: $1) }
    }

    /// A plain row: a section's header would stay on top of the rows, which have no background to cover them.
    private func header(@ViewBuilder _ title: () -> some View) -> some View {
        title()
            .font(.subheadline.weight(.semibold)).foregroundStyle(Color.primary.opacity(0.7)).lineLimit(1)
            .listRowInsets(EdgeInsets(top: 12, leading: 0, bottom: 4, trailing: 0))
            .listRowBackground(Color.clear).listRowSeparator(.hidden)
            .accessibilityAddTraits(.isHeader)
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
        .listRowInsets(EdgeInsets(top: 7, leading: 0, bottom: 7, trailing: 0))
        .listRowBackground(Color.clear)
        .listRowSeparatorTint(Color.primary.opacity(0.12))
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
