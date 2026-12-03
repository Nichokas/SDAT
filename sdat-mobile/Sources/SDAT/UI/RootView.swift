import SwiftUI
import os

let gestureLog = Logger(subsystem: "com.nichokas.SDAT", category: "gesture")
let launchStart = Date()
let chromeLog = Logger(subsystem: "com.nichokas.SDAT", category: "chrome")

/// Tabs with a custom Liquid Glass bottom chrome:
/// - root, not scrolled: expanded tab bar + circular miniplayer
/// - root, scrolled down: tab circle + capsule miniplayer
/// - detail pages: full-width capsule miniplayer, no tab bar
/// - Settings: nothing
struct RootView: View {
    @Environment(Player.self) private var player
    @Environment(Chrome.self) private var chrome

    var body: some View {
        @Bindable var chrome = chrome
        @Bindable var lastFm = LastFmAccount.shared
        @Bindable var importer = SpotifyImporter.shared
        TabView(selection: $chrome.tab) {
            Tab(value: AppTab.discover) {
                NavigationStack(path: chrome.binding(.discover)) { DiscoverView().routes() }
                    .toolbar(.hidden, for: .tabBar)
            }
            Tab(value: AppTab.search) {
                NavigationStack(path: chrome.binding(.search)) { SearchView().routes() }
                    .toolbar(.hidden, for: .tabBar)
            }
            Tab(value: AppTab.stats) {
                NavigationStack(path: chrome.binding(.stats)) { StatsView().routes() }
                    .toolbar(.hidden, for: .tabBar)
            }
            Tab(value: AppTab.collection) {
                NavigationStack(path: chrome.binding(.collection)) { CollectionView().routes() }
                    .toolbar(.hidden, for: .tabBar)
            }
        }
        .overlay(alignment: .bottom) { BottomChrome().ignoresSafeArea(.keyboard) }
        .overlay(alignment: .leading) { OfflinePill() }
        .overlay { MiniFanOverlay() }
        .toastOverlay(chrome.showPlayer ? nil : chrome.toast)
        .onChange(of: chrome.tab) { chrome.setCollapsed(false) }
        .sheet(isPresented: $chrome.showPlayer) { PlayerSheet() }
        // While the player is up, PlayerSheet presents the picker: a second sheet here would replace it.
        .sheet(item: Binding(get: { chrome.showPlayer ? nil : chrome.playlistPickerTrack },
                             set: { chrome.playlistPickerTrack = $0 })) { t in PlaylistPicker(track: t) }
        .sheet(item: Binding(get: { chrome.showPlayer ? nil : chrome.joinPlaylistLink },
                             set: { chrome.joinPlaylistLink = $0 })) { JoinPlaylistSheet(link: $0.url.absoluteString) }
        .sheet(item: $importer.sheet) { kind in
            switch kind {
            case .playlist: SpotifyImportSheet()
            case .likedSongs: LikedSongsImportSheet()
            }
        }
        .sheet(item: $lastFm.authPage, onDismiss: { LastFmAccount.shared.finish() }) { u in SafariView(url: u.url).ignoresSafeArea() }
        .alert("Playback error", isPresented: Binding(
            get: { player.error != nil },
            set: { if !$0 { player.error = nil } }
        )) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(player.error ?? "")
        }
        .onAppear { chromeLog.notice("root appeared \(Date().timeIntervalSince(launchStart), format: .fixed(precision: 3)) s after first use") }
        .task { await OwnPlaylists.shared.load() }
        // The stats take a while to load, so they start with the app rather than when their tab opens.
        .task(id: lastFm.name) {
            if Session.shared.signedIn, let user = LastFmAccount.shared.name {
                let store = StatsStore.shared
                store.ensure(store.key(for: user))
            }
        }
    }
}

extension Track: Identifiable {}

extension View {
    func toastOverlay(_ text: String?) -> some View {
        overlay(alignment: .top) {
            if let text {
                Text(text).font(.subheadline.weight(.semibold)).padding(.horizontal, 16).padding(.vertical, 10)
                    .glassEffect().padding(.top, 8).transition(.move(edge: .top).combined(with: .opacity))
            }
        }
        .animation(.spring(duration: 0.35), value: text)
    }
}

private struct BottomChrome: View {
    @Environment(Player.self) private var player
    @Environment(Chrome.self) private var chrome
    @Namespace private var ns
    @State private var W: CGFloat = 0

    var body: some View {
        let hasMini = player.current != nil && !chrome.inSettings
        // Spacing 0: bar and miniplayer stay separate shapes (no pinched neck);
        // glassEffectID still morphs each between its states.
        let on = hasMini && !chrome.inDetail
        let m = MorphProbe(t: on ? chrome.morphT : 0, W: W)
        let banner = HandoffHub.shared.showsBanner && !chrome.inSettings ? HandoffHub.shared.elsewhere : nil
        let pill = SpotifyImportPill.shows(SpotifyImporter.shared) && !chrome.inSettings
        VStack(spacing: Self.bannerGap) {
            if pill {
                SpotifyImportPill().transition(.move(edge: .bottom).combined(with: .opacity))
            }
            if let banner {
                HandoffBanner(elsewhere: banner).transition(.move(edge: .bottom).combined(with: .opacity))
            }
            GlassEffectContainer(spacing: 0) {
                m.content(hasMini: hasMini, inDetail: chrome.inDetail, ns: ns, pressed: chrome.miniPressed)
            }
            // Measure the available width OUTSIDE the content so it can't feed back into itself.
            .frame(maxWidth: .infinity)
            .background {
                Color.clear.onGeometryChange(for: CGFloat.self) { $0.size.width } action: { w in
                    if abs(w - W) > 0.5 { chromeLog.notice("bar width \(Double(w), format: .fixed(precision: 1))"); W = w }
                }
            }
        }
        .padding(.horizontal, 24)
        .padding(.bottom, 12)
        .animation(Motion.bar, value: ChromeState(detail: chrome.inDetail, mini: hasMini))
        .animation(Motion.bar, value: banner == nil)
        .animation(Motion.bar, value: pill)
    }

    static let bannerGap: CGFloat = 10
}

/// Animatable wrapper: SwiftUI interpolates `t`, and each frame recomputes the whole
/// layout from `Morph.frame`, so both widths always come from one budget.
private struct MorphProbe: View, Animatable {
    var t: CGFloat
    let W: CGFloat
    var animatableData: CGFloat { get { t } set { t = newValue } }
    private var hasMini = false, inDetail = false, pressed = false
    private var ns: Namespace.ID?

    init(t: CGFloat, W: CGFloat) { self.t = t; self.W = W }

    func content(hasMini: Bool, inDetail: Bool, ns: Namespace.ID, pressed: Bool) -> MorphProbe {
        var c = self; c.hasMini = hasMini; c.inDetail = inDetail; c.ns = ns; c.pressed = pressed; return c
    }

    var body: some View {
        let f = Morph.frame(width: Double(W), t: Double(t))
        let sized = hasMini && !inDetail && W > 0
        let tabF = CGFloat(hasMini && !inDetail ? f.f : 0)
        let miniF = CGFloat(f.f)
        HStack(spacing: 0) {
            if !inDetail {
                TabBar(p: tabF)
                    .frame(width: sized ? CGFloat(f.tabW) : nil, height: 62 - 8 * tabF)
                    .frame(maxWidth: sized ? nil : .infinity)
                    .glassEffect(.regular.interactive(), in: .capsule)
                    .glassEffectID("tabs", in: ns!)
            }
            if hasMini {
                if !inDetail { Spacer(minLength: CGFloat(Morph.gap)) }
                MiniPlayer(style: inDetail ? .wide : (miniF >= 0.5 ? .capsule : .circle),
                           p: inDetail ? 1 : miniF)
                    // Explicit width (never content-sized), see layout-loop note in history.
                    .frame(width: sized ? CGFloat(f.miniW) : nil, height: inDetail ? 62 : 62 - 8 * miniF)
                    .frame(maxWidth: sized ? nil : .infinity)
                    .glassEffect(.regular.interactive(), in: .capsule)
                    .glassEffectID("mini", in: ns!)
                    .scaleEffect(pressed ? 1.08 : 1)
                    .animation(.spring(response: 0.25, dampingFraction: 0.7), value: pressed)
            }
        }
        .frame(maxWidth: .infinity)
    }
}

/// Custom tab bar styled like the native iOS 26 one: glass capsule, sliding selection pill,
/// SF Symbols without labels (four tabs leave no room for them), bounce + haptic on selection.
private struct TabBar: View {
    /// Collapse progress, 0 = full bar, 1 = circle.
    let p: CGFloat
    private var collapsed: Bool { p >= 0.5 }
    @Environment(Chrome.self) private var chrome
    @State private var bounce = 0
    /// Pill position, animated on its own so the tab content swap stays un-animated.
    @State private var selected: AppTab?
    @State private var barWidth: CGFloat = 0
    @State private var dragX: CGFloat?
    @State private var hovered: Int?
    @State private var pressed = false
    @State private var pillL: CGFloat = 0
    @State private var pillR: CGFloat = 0

    /// Front edge (direction of travel) springs fast, back edge lags: the pill stretches
    /// toward the target, then the back edge catches up with a small overshoot.
    private func movePill(to x: CGFloat, width w: CGFloat, fast: Double, slow: Double) {
        let right = x > pillL
        let front = Animation.spring(response: fast, dampingFraction: 0.72)
        let back = Animation.spring(response: slow, dampingFraction: 0.7)
        withAnimation(right ? front : back) { pillR = x + w }
        withAnimation(right ? back : front) { pillL = x }
    }

    private func select(_ tab: AppTab) {
        if tab == (selected ?? chrome.tab) {
            if chrome.tab == tab { chrome.paths[tab] = [] }
            return
        }
        chrome.tab = tab
        withAnimation(Motion.pill) { selected = tab }
        bounce += 1
    }

    private let items: [(AppTab, String, String)] = [
        (.discover, "Discover", "signpost.right.and.left.fill"),
        (.search, "Search", "magnifyingglass"),
        (.stats, "Stats", "chart.bar.fill"),
        (.collection, "My Collection", "music.note.house.fill"),
    ]

    var body: some View {
        // Fixed-size base (Color.clear takes exactly the frame the parent gives); contents are
        // overlays, which can NEVER change the shape's size. Before, the wider expanded tabs
        // made the flexible frame report their width, the outer fixed frame then centred that
        // oversized view, shifting the round icon outside the disc (detached house icon).
        Color.clear
            .overlay(alignment: .leading) {
                expanded
                    .frame(width: p > 0 && barWidth > 0 ? barWidth + 8 : nil)
                    .scaleEffect(Morph.outScale(p), anchor: .leading)
                    .opacity(Morph.outAlpha(p))
                    .allowsHitTesting(!collapsed)
            }
            .overlay(alignment: .leading) {
                circle
                    .scaleEffect(Morph.inScale(p))
                    .opacity(Morph.inAlpha(p))
                    .allowsHitTesting(collapsed)
            }
        .clipShape(.capsule)
    }

    @ViewBuilder private var circle: some View {
            let cur = items.first { $0.0 == chrome.tab } ?? items[0]
            Button { chrome.holdsOpen = true; chrome.setCollapsed(false) } label: {
                Image(systemName: cur.2).font(.system(size: 21, weight: .medium)).foregroundStyle(.blue)
                    .frame(width: 54)
                    .frame(maxHeight: .infinity)
                    .contentShape(.circle)
            }
            .buttonStyle(.plain)
    }

    @ViewBuilder private var expanded: some View {
            let idx = items.firstIndex { $0.0 == (selected ?? chrome.tab) } ?? 0
            let shown = hovered ?? idx
            let w3 = barWidth / CGFloat(items.count)
            HStack(spacing: 0) {
                ForEach(Array(items.enumerated()), id: \.offset) { i, item in
                    let on = shown == i
                    Image(systemName: item.2)
                        .symbolVariant(on ? .fill : .none)
                        .font(.system(size: 21, weight: on ? .semibold : .medium))
                        .symbolEffect(.bounce, value: i == idx ? bounce : 0)
                        .foregroundStyle(on ? Color.blue : .primary)
                        .frame(maxWidth: .infinity, minHeight: 54)
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel(item.1)
                        .accessibilityAddTraits(i == idx ? [.isButton, .isSelected] : .isButton)
                        .accessibilityAction { select(item.0) }
                }
            }
            .background(alignment: .leading) {
                // Liquid pill: its two edges spring separately (the leading edge in the
                // direction of travel is quicker), so it stretches while moving and
                // settles with a slight overshoot. Real interactive glass, no flat fill.
                // Clear lens in its own container so it never metaball-merges with the
                // miniplayer; slightly taller than the bar, more so while pressed.
                // At rest: a faint, nearly clear capsule inside the bar (like native).
                // Pressed/dragged: a clear glass lens that grows past the bar edges.
                ZStack {
                    if pressed {
                        GlassEffectContainer(spacing: 0) {
                            Color.clear
                                .frame(width: max(pillR - pillL + 6, 0), height: 70)
                                .glassEffect(.clear.interactive(), in: .capsule)
                        }
                        .transition(.scale(scale: 0.85).combined(with: .opacity))
                    } else {
                        Capsule().fill(Color.primary.opacity(0.1))
                            .frame(width: max(pillR - pillL, 0), height: 54)
                            .transition(.opacity)
                    }
                }
                .frame(width: max(pillR - pillL, 0))
                    .offset(x: pillL)
            }
            .contentShape(.capsule)
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { w in
                guard p == 0, abs(w - barWidth) > 0.5 else { return }
                barWidth = w
                let w3 = w / CGFloat(items.count)
                pillL = CGFloat(idx) * w3; pillR = pillL + w3
            }
            .gesture(DragGesture(minimumDistance: 0)
                .onChanged { g in
                    guard w3 > 0 else { return }
                    if !pressed { withAnimation(.snappy(duration: 0.2)) { pressed = true } }
                    // Tiny movement = tap: keep the pill put until release.
                    guard abs(g.translation.width) > 6 || dragX != nil else { return }
                    let x = min(max(g.location.x - w3 / 2, 0), barWidth - w3)
                    dragX = x
                    movePill(to: x, width: w3, fast: 0.18, slow: 0.32)
                    let h = min(max(Int(g.location.x / w3), 0), items.count - 1)
                    if hovered != h { hovered = h }
                }
                .onEnded { g in
                    let i = w3 > 0 ? min(max(Int(g.location.x / w3), 0), items.count - 1) : idx
                    hovered = nil
                    dragX = nil
                    withAnimation(Motion.pill) { pressed = false }
                    select(items[i].0)
                    movePill(to: CGFloat(i) * w3, width: w3, fast: 0.3, slow: 0.45)
                })
            .padding(4)
            .sensoryFeedback(.selection, trigger: chrome.tab)
            .sensoryFeedback(.selection, trigger: hovered) { _, n in n != nil }
            .onAppear { if selected == nil { selected = chrome.tab } }
            .onChange(of: chrome.tab) { _, t in
                if selected != t { withAnimation(Motion.pill) { selected = t } }
                if dragX == nil, let i = items.firstIndex(where: { $0.0 == t }), barWidth > 0 {
                    let w3 = barWidth / CGFloat(items.count)
                    movePill(to: CGFloat(i) * w3, width: w3, fast: 0.3, slow: 0.45)
                }
            }
        }
}

extension View {
    func routes() -> some View {
        navigationDestination(for: Route.self) { route in
            Group {
                switch route {
                case .album(let id): AlbumView(id: id)
                case .playlist(let id): PlaylistView(id: id)
                case .downloads: DownloadsView()
                case .leaderboard: LeaderboardView()
                case .artist(let id): ArtistView(id: id)
                case .settings: SettingsView()
                case .diagnostics: DiagnosticsView()
                case .collectionTracks: FavouriteTracksPage().id(Favs.shared.revision)
                case .collectionAlbums:
                    SortedList(saved: \.albumSort) { order in PagedAlbums(title: "Albums", makePager: { collectionAlbums(order: order) }) }
                        .id(Favs.shared.revision)
                case .collectionArtists:
                    SortedList(saved: \.artistSort) { order in PagedArtists(title: "Artists", makePager: { collectionArtists(order: order) }) }
                        .id(Favs.shared.revision)
                case .collectionPlaylists: CollectionPlaylistsPage()
                case .explore(let path, let title): ExploreView(path: path, title: title)
                }
            }
            .bottomSpace()
        }
        .bottomSpace()
    }

    /// Room for the floating bottom chrome.
    func bottomSpace() -> some View {
        safeAreaInset(edge: .bottom, spacing: 0) { BottomSpace() }
    }

    /// Collapses the bottom chrome when a root list scrolls down.
    func collapsesChrome() -> some View {
        // Keyed on the offset, not on "past the threshold": after a tab switch expands the
        // bar over a list that is already scrolled, the next scroll must collapse it again.
        onScrollGeometryChange(for: CGFloat.self) { g in
            g.contentOffset.y + g.contentInsets.top
        } action: { _, y in
            // Two thresholds, so a finger resting around one does not reverse the morph.
            let c = Chrome.shared
            if y >= 50 { if !c.holdsOpen { c.setCollapsed(true) } } else if y < 20 { c.setCollapsed(false) }
        }
        .onScrollPhaseChange { _, phase in
            if phase != .decelerating { Chrome.shared.holdsOpen = false }
        }
    }

    /// Profile button that opens Settings; `leaderboard` adds the Stats tab's trophy before it.
    func profileToolbar(leaderboard: Bool = false) -> some View {
        // Large title on the same row as the profile button (like the Discover header).
        toolbarTitleDisplayMode(.inlineLarge)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) { ProfileAndDownloads(leaderboard: leaderboard) }
                .sharedBackgroundVisibility(.hidden)
        }
    }
}

/// Toolbar profile photo (the toolbar supplies the native glass).
struct ProfileToolbarButton: View {
    @State private var profile = Profile.shared
    var body: some View {
        Button { Chrome.shared.push(.settings) } label: {
            Avatar(url: profile.pictureURL).frame(width: 30, height: 30)
        }
        .task { await profile.load() }
    }
}

/// Picker of the user's own playlists for "Add to playlist".
struct PlaylistPicker: View {
    let track: Track
    @Environment(\.dismiss) private var dismiss
    @State private var store = OwnPlaylists.shared
    @State private var search = ""
    @State private var creating = false
    @State private var error: String?

    var body: some View {
        let found = store.list.filter { playlistMatches($0.name, search) }
        NavigationStack {
            List {
                if let error { ErrorBanner(text: error) }
                Button { creating = true } label: { Label("New Playlist", systemImage: "plus") }
                ForEach(found, id: \.id) { p in
                    Button {
                        dismiss()
                        Task {
                            do {
                                try await addToPlaylist(playlistId: p.id, trackId: track.id)
                                Chrome.shared.flash("Added to \(p.name)")
                            } catch { Chrome.shared.flash(friendlyMessage(error)) }
                        }
                    } label: {
                        LabeledContent(p.name, value: "\(p.trackCount)")
                    }
                    .foregroundStyle(.primary)
                }
                if store.list.isEmpty {
                    ContentUnavailableView("No playlists", systemImage: "music.note.list").listRowSeparator(.hidden)
                } else if found.isEmpty {
                    ContentUnavailableView.search(text: search).listRowSeparator(.hidden)
                }
            }
            .searchable(text: $search, placement: .navigationBarDrawer(displayMode: .always), prompt: "Find a playlist")
            .navigationTitle("Add to Playlist")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("Cancel") { dismiss() } }
            .navigationDestination(isPresented: $creating) {
                PlaylistForm(title: "New Playlist", action: "Create", draft: PlaylistDraft(name: coreTrimmed(search)), save: createAndAdd)
            }
        }
        .presentationDetents([.medium, .large])
        .task { await store.load(force: true) }
    }

    private func createAndAdd(_ draft: PlaylistDraft) async throws {
        let account = store.account
        let new = try await store.create(draft)
        do {
            try await store.change(as: account) { try await addToPlaylist(playlistId: new.id, trackId: track.id) }
            dismiss()
            Chrome.shared.flash("Added to \(new.name)")
        } catch where !(error is CancellationError) {
            // Back to the list, which has the new playlist: the form would create another one.
            search = ""
            self.error = "Created “\(new.name)”, but the song wasn’t added. \(playlistMessage(error))"
            creating = false
        }
    }
}

private struct ChromeState: Equatable { var detail, mini: Bool }

/// Bottom inset under the bar, plus the Handoff banner and the import pill while they show.
private struct BottomSpace: View {
    var body: some View {
        Color.clear.frame(height: 78 + BottomSpace.banner)
    }

    /// Height the Handoff banner and the import pill add above the bar, 0 while hidden.
    @MainActor static var banner: CGFloat {
        guard !Chrome.shared.inSettings else { return 0 }
        let handoff = HandoffHub.shared.showsBanner ? HandoffBanner.height + BottomChrome.bannerGap : 0
        let pill = SpotifyImportPill.shows(SpotifyImporter.shared) ? SpotifyImportPill.height + BottomChrome.bannerGap : 0
        return handoff + pill
    }
}

/// Height of the bottom chrome above the safe area: the bar plus the Handoff banner and import pill while they show.
@MainActor var bottomChromeHeight: CGFloat { 90 + BottomSpace.banner }

/// Bottom-bar motion: native ease-in/ease-out springs, a little slower through the middle.
enum Motion {
    static let pill = Animation.spring(response: 0.4, dampingFraction: 0.86)
    static let bar = Animation.smooth(duration: 0.4)
}

/// Profile button, preceded by a download-status button only while downloads are queued
/// or running (live state only, so it never survives a relaunch).
struct ProfileAndDownloads: View {
    var leaderboard = false

    var body: some View {
        let active = Downloads.shared.isActive
        GlassEffectContainer(spacing: 8) {
            HStack(spacing: 8) {
                if leaderboard { LeaderboardButton() }
                if active {
                    DownloadStatusButton()
                        .transition(.scale(scale: 0.4).combined(with: .opacity))
                }
                ProfileButton(size: 44)
            }
        }
        .animation(.spring(duration: 0.4, bounce: 0.2), value: active)
    }
}

struct DownloadStatusButton: View {
    var body: some View {
        let p = Downloads.shared.batchProgress
        Button { Chrome.shared.push(.downloads) } label: {
            Image(systemName: "arrow.down")
                .font(.system(size: 17, weight: .semibold))
                .foregroundStyle(.primary)
                .frame(width: 44, height: 44)
                .overlay {
                    Circle().trim(from: 0, to: max(0.001, p))
                        .stroke(Color.blue, style: StrokeStyle(lineWidth: 3, lineCap: .round))
                        .rotationEffect(.degrees(-90))
                        .padding(1.5)
                        .animation(.easeInOut(duration: 0.35), value: p)
                }
        }
        .buttonStyle(.plain)
        .glassEffect(.regular.interactive(), in: .circle)
        .accessibilityLabel("Downloads")
        .accessibilityValue("\(Int(p * 100)) percent")
    }
}
