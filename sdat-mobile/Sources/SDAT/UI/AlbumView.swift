import SwiftUI
import UIKit

struct AlbumView: View {
    let id: String
    @Environment(Recents.self) private var recents
    @Environment(Player.self) private var player
    @State private var detail: AlbumDetail?
    @State private var offline: [Track]?
    @State private var error: String?

    var body: some View {
        Group {
            if let d = detail {
                DetailPage(
                    title: d.album.title,
                    subtitle: [d.album.artistLine, d.album.releaseDate.map { String($0.prefix(4)) }].compactMap { $0 }.joined(separator: " · "),
                    subtitleRoute: d.album.artists.first.map { Route.artist($0.id) },
                    cover: d.album.coverUrlLarge ?? d.album.coverUrl,
                    coverVideo: d.album.coverVideoUrl,
                    mosaic: [],
                    tracks: d.tracks,
                    loadingMore: false,
                    footer: Fmt.summary(count: d.album.trackCount, secs: d.album.durationSecs),
                    favourite: (.album, d.album.id),
                    numbered: true,
                    ownPlaylistId: nil,
                    onRemoved: { _ in }
                )
                .onAppear {
                    recents.add(.init(kind: .album, id: d.album.id, title: d.album.title,
                                      subtitle: d.album.artistLine, coverUrl: d.album.coverUrl))
                }
            } else if let t = offline, let a = t.first?.album {
                let info = Downloads.shared.albumInfo(id)
                DetailPage(
                    title: a.title,
                    subtitle: [info.artist ?? t.first?.artistLine, info.year].compactMap { $0 }.joined(separator: " · "),
                    subtitleRoute: nil,
                    cover: a.coverUrlLarge ?? a.coverUrl,
                    mosaic: [],
                    tracks: t,
                    loadingMore: false,
                    footer: "Offline – showing downloaded songs only\n" + Fmt.summary(count: UInt32(t.count), secs: t.reduce(0) { $0 + $1.durationSecs }),
                    favourite: nil,
                    numbered: false,
                    ownPlaylistId: nil,
                    onRemoved: { _ in }
                )
            } else if let error {
                ContentUnavailableView {
                    Label("Couldn't load", systemImage: "wifi.exclamationmark")
                } description: { Text(error) } actions: {
                    Button("Retry") { self.error = nil; Task { await load() } }.buttonStyle(.glass)
                }
            } else {
                DetailSkeleton()
            }
        }
        .task { await load() }
    }

    private func load() async {
        guard detail == nil else { return }
        do {
            let d = try await withDeadline(10) { try await album(id: id) }
            detail = d; offline = nil
            Downloads.shared.note(d)
        } catch {
            let local = Downloads.shared.tracks(inAlbum: id)
            if !local.isEmpty { offline = local } else { self.error = friendlyMessage(error) }
        }
    }
}

struct DeadlineError: LocalizedError { var errorDescription: String? { "The request timed out." } }

/// Returns `op`'s result, or throws after `seconds` without waiting for `op` to finish
/// (a hung network call can't keep a page on its skeleton).
@MainActor
func withDeadline<T: Sendable>(_ seconds: Double, _ op: @escaping @Sendable () async throws -> T) async throws -> T {
    try await withCheckedThrowingContinuation { (c: CheckedContinuation<T, Error>) in
        var done = false
        func finish(_ r: Result<T, Error>) { guard !done else { return }; done = true; c.resume(with: r) }
        Task { @MainActor in
            do { let v = try await op(); finish(.success(v)) } catch { finish(.failure(error)) }
        }
        Task { @MainActor in
            try? await Task.sleep(for: .seconds(seconds)); finish(.failure(DeadlineError()))
        }
    }
}

/// Header + first page render immediately; remaining pages stream in behind.
struct PlaylistView: View {
    let id: String
    @Environment(Recents.self) private var recents
    @State private var loaded: Playlist?
    @State private var songs: PlaylistSongs
    @State private var error: String?
    @State private var loadAttempt = 0
    @State private var own = OwnPlaylists.shared
    @State private var showCollaborators = false
    @State private var reordering = false
    @State private var editing = false
    @State private var confirmDelete = false
    @State private var deleting = false
    @State private var lastMosaic: [String] = []

    init(id: String) {
        self.id = id
        _songs = State(initialValue: PlaylistSongs(id: id))
    }

    private var pl: Playlist? { loaded.map { own.edits.applied(to: $0) } }

    var body: some View {
        ZStack {
            if let pl {
                let mine = pl.isMix ? nil : own.list.first { $0.id == pl.id }
                DetailPage(
                    title: pl.title,
                    subtitle: mine?.owned == true ? "My playlist" : [pl.creator, pl.isMix ? "Mix" : "Playlist"].compactMap { $0 }.joined(separator: " · "),
                    subtitleRoute: nil,
                    cover: pl.coverUrlLarge ?? pl.coverUrl,
                    mosaic: mosaic,
                    tracks: songs.order.shown,
                    loadingMore: songs.loading || !songs.started,
                    footer: [Fmt.summary(count: pl.trackCount, secs: pl.durationSecs), Fmt.updated(pl.updatedAt)].compactMap { $0 }.joined(separator: "\n"),
                    favourite: mine?.owned == true ? nil : (pl.isMix ? .mix : .playlist, pl.id),
                    numbered: false,
                    // A song removed under a waiting move could be the place it goes to.
                    ownPlaylistId: songs.saving ? nil : mine?.id,
                    onRemoved: { songs.remove($0) },
                    paginationError: songs.error,
                    onRetryMore: songs.finished ? nil : retry,
                    ownMenu: mine.map { AnyView(ownMenu(owned: $0.owned)) },
                    reorder: reordering ? DetailPage.Reorder(move: { songs.move(from: $0, to: $1) }, done: { reordering = false }) : nil
                )
            } else if let error {
                ContentUnavailableView {
                    Label("Couldn't load", systemImage: "wifi.exclamationmark")
                } description: {
                    Text(error)
                } actions: {
                    Button("Retry", action: retry).buttonStyle(.glass)
                }
            } else {
                DetailSkeleton()
            }
        }
        .toolbar {
            if let pl, !pl.isMix, !reordering {
                SortMenu(order: songs.sort, standard: nil, pick: sort)
                    // Another list would not know that moves are being sent, and let songs be removed meanwhile.
                    .disabled(songs.saving)
            }
        }
        .task(id: loadAttempt) { await load() }
        // A failed move loads the songs again.
        .onChange(of: songs.movable) { if !songs.movable { reordering = false } }
        .sheet(isPresented: $showCollaborators) {
            if let pl {
                CollaboratorsSheet(playlistId: pl.id, name: pl.title, cover: pl.coverUrl, trackCount: pl.trackCount)
            }
        }
        .sheet(isPresented: $editing) {
            if let pl {
                NavigationStack {
                    PlaylistForm(title: "Edit Details", action: "Save",
                                 draft: PlaylistDraft(name: pl.title, description: pl.description)) { draft in
                        try await own.update(pl.id, draft)
                        editing = false
                        remember(pl)
                    }
                }
            }
        }
        .confirmationDialog("Delete “\(pl?.title ?? "")”?", isPresented: $confirmDelete, titleVisibility: .visible) {
            Button("Delete Playlist", role: .destructive, action: delete)
        } message: {
            Text("This can’t be undone.")
        }
    }

    @ViewBuilder private func ownMenu(owned: Bool) -> some View {
        Button("Collaborators", systemImage: "person.2") { showCollaborators = true }
        Button("Reorder Songs", systemImage: "arrow.up.arrow.down") { reordering = true }
            .disabled(!songs.movable || songs.order.shown.count < 2)
        if owned {
            Button("Edit Details", systemImage: "pencil") { editing = true }
            Button("Delete Playlist", systemImage: "trash", role: .destructive) { confirmDelete = true }
                .disabled(deleting || songs.saving)
        }
    }

    /// From the playlist's own order: a sort must not change the artwork.
    private var mosaic: [String] {
        songs.sort == nil && !songs.order.shown.isEmpty ? mosaicCovers : lastMosaic
    }

    private var mosaicCovers: [String] {
        // Stops at the fourth cover: this runs on every page of a playlist still loading.
        var c: [String] = []
        for t in songs.order.shown {
            guard let u = t.album?.coverUrl, !c.contains(u) else { continue }
            c.append(u)
            if c.count == 4 { return c }
        }
        return []
    }

    private func retry() {
        guard !songs.loading else { return }
        songs.clearError()
        loadAttempt += 1
    }

    private func sort(_ order: TrackOrder?) {
        lastMosaic = mosaic
        songs = PlaylistSongs(id: id, sort: order)
        loadAttempt += 1
    }

    private func load() async {
        let songs = self.songs
        async let rest: Void = songs.load()
        await loadHeader()
        await rest
    }

    private func loadHeader() async {
        guard loaded == nil else { return }
        error = nil
        do {
            let account = own.account
            let p = try await withDeadline(12) { [id] in try await playlist(id: id) }
            // Signed out or deleted meanwhile: it must not come back to the recents.
            guard account == own.account, !own.edits.deleted.contains(id) else { return }
            loaded = p
            remember(p)
        } catch is CancellationError {
            return
        } catch {
            self.error = friendlyMessage(error)
        }
    }

    private func remember(_ p: Playlist) {
        let pl = own.edits.applied(to: p)
        recents.add(.init(kind: pl.isMix ? .mix : .playlist, id: pl.id, title: pl.title, subtitle: pl.creator ?? "", coverUrl: pl.coverUrl))
    }

    private func delete() {
        guard let pl, !deleting else { return }
        deleting = true
        Task {
            do {
                try await own.delete(pl.id)
                Chrome.shared.flash("Deleted \(pl.title)")
            } catch {
                deleting = false
                if !(error is CancellationError) { Chrome.shared.flash(playlistMessage(error)) }
            }
        }
    }
}

/// Album / playlist page per the dark design with a backdrop derived from the cover.
struct DetailPage: View {
    let title: String
    let subtitle: String
    let subtitleRoute: Route?
    let cover: String?
    var coverVideo: String? = nil
    let mosaic: [String]
    let tracks: [Track]
    let loadingMore: Bool
    let footer: String
    let favourite: (FavouriteKind, String)?
    let numbered: Bool
    let ownPlaylistId: String?
    let onRemoved: (String) -> Void
    var paginationError: String? = nil
    var onRetryMore: (() -> Void)? = nil
    /// Menu items of a playlist the user can edit.
    var ownMenu: AnyView? = nil
    /// Set while the songs are being reordered.
    var reorder: Reorder? = nil
    @Environment(Player.self) private var player
    @State private var isFav = false

    struct Reorder {
        let move: (IndexSet, Int) -> Void
        let done: () -> Void
    }

    var body: some View {
        List {
            VStack(spacing: 12) {
                artwork.frame(maxWidth: 280)
                    .overlay { RoundedRectangle(cornerRadius: 14).strokeBorder(Color.primary.opacity(0.1), lineWidth: 1) }
                    .shadow(color: .black.opacity(0.35), radius: 24, y: 14)
                Text(title).font(.title.bold()).multilineTextAlignment(.center).padding(.top, 8)
                if let subtitleRoute {
                    Button { Chrome.shared.push(subtitleRoute) } label: {
                        HStack(spacing: 4) {
                            Text(subtitle)
                            Image(systemName: "chevron.right").font(.caption.weight(.semibold)).opacity(0.6)
                        }
                    }
                    .buttonStyle(.plain).foregroundStyle(Color.primary.opacity(0.75))
                } else {
                    Text(subtitle).foregroundStyle(.secondary)
                }
                PlayShuffleButtons(
                    play: { if player.shuffle { player.setShuffle(false) }; player.play(tracks, from: title) },
                    shuffle: { player.playShuffled(tracks, from: title) }
                )
                .disabled(tracks.isEmpty)
                .padding(.top, 6)
                if !loadingMore, let onRetryMore {
                    Text(paginationError == nil ? "Playlist may be incomplete" : "Couldn't load all tracks")
                        .font(.headline)
                    if let paginationError {
                        Text(paginationError).font(.footnote).foregroundStyle(.secondary)
                    }
                    Button("Retry", action: onRetryMore).buttonStyle(.glass)
                }
            }
            .frame(maxWidth: .infinity)
            .listRowSeparator(.hidden)
            .listRowBackground(Color.clear)

            Group {
                if let reorder {
                    ForEach(playlistRows(tracks), id: \.key) { row in
                        TrackRow(track: row.track).moveDisabled(row.track.playlistItemId == nil)
                    }
                    .onMove(perform: reorder.move)
                } else {
                    TrackList(tracks: tracks, source: title, showCover: !numbered, numbered: numbered,
                              ownPlaylistId: ownPlaylistId, onRemoved: onRemoved)
                }
            }
            .listRowBackground(Color.clear)

            if loadingMore { ProgressView().frame(maxWidth: .infinity).listRowBackground(Color.clear).listRowSeparator(.hidden) }
            Text(footer).font(.footnote).foregroundStyle(.secondary)
                .listRowSeparator(.hidden).listRowBackground(Color.clear)
        }
        .listStyle(.plain)
        .environment(\.editMode, .constant(reorder == nil ? .inactive : .active))
        .scrollContentBackground(.hidden)
        .background { CoverBackdrop(url: cover) }
        .scrollEdgeEffectStyle(.soft, for: .all)
        .toolbar {
            if let reorder {
                Button("Done", action: reorder.done)
            } else {
                menu
            }
        }
        .task {
            guard let favourite else { return }
            isFav = (try? await isFavourite(kind: favourite.0, id: favourite.1)) ?? false
        }
    }

    @ViewBuilder private var menu: some View {
        if let favourite {
            Button { toggleFav(favourite) } label: { Image(systemName: isFav ? "checkmark" : "plus") }
                .tint(.primary)
        }
        Menu {
            Button("Play Next", systemImage: "text.line.first.and.arrowtriangle.forward") {
                if !Live.shared.userPlayNext(tracks) { player.playNext(tracks) }
            }
            Button("Add to Queue", systemImage: "text.line.last.and.arrowtriangle.forward") {
                if !Live.shared.userEnqueue(tracks) { player.addToQueue(tracks) }
            }
            DownloadButton(tracks: tracks)
            if let ownMenu {
                Divider()
                ownMenu
            }
            if let favourite {
                Button(isFav ? "Remove from Collection" : "Add to Collection", systemImage: isFav ? "star.slash" : "star") { toggleFav(favourite) }
            }
        } label: { Image(systemName: "ellipsis").foregroundStyle(.primary) }
        .tint(.primary)
    }

    @ViewBuilder private var artwork: some View {
        if mosaic.count == 4 {
            Grid(horizontalSpacing: 0, verticalSpacing: 0) {
                GridRow { Cover(url: mosaic[0], radius: 0); Cover(url: mosaic[1], radius: 0) }
                GridRow { Cover(url: mosaic[2], radius: 0); Cover(url: mosaic[3], radius: 0) }
            }
            .clipShape(.rect(cornerRadius: 14))
        } else {
            Cover(url: cover, video: coverVideo, radius: 14)
        }
    }

    private func toggleFav(_ f: (FavouriteKind, String)) {
        let target = !isFav
        isFav = target
        Task {
            do { try await setFavourite(kind: f.0, id: f.1, favourite: target) } catch { isFav = !target; Chrome.shared.flash(friendlyMessage(error)) }
        }
    }
}

/// A halo of the cover's two main colours over a deep (or, in light mode, pale) tone of the first,
/// brightest behind the artwork. It breathes and drifts with the track's tempo while
/// `animated` (still under Reduce Motion).
struct CoverBackdrop: View {
    let url: String?
    var animated = false
    var bpm: Double?
    @Environment(\.colorScheme) private var colorScheme
    @State private var glow: CoverGlow?
    // Phase is counted in beats and only advances while moving, so pausing or a new tempo
    // changes the speed instead of making the backdrop jump.
    @State private var beats: Double = 0
    @State private var run: (start: Date, beatsPerSecond: Double)?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    private var moving: Bool { animated && !reduceMotion }

    var body: some View {
        let light = colorScheme == .light
        ZStack {
            Color(.systemBackground)
            if let glow {
                glow.primary.ground(light: light)
                    .id(glow)
                    .transition(.opacity)
                GeometryReader { g in
                    let w = g.size.width
                    TimelineView(.animation(minimumInterval: 1.0 / 30.0, paused: !moving)) { ctx in
                        let b = beats + (run.map { max(0, ctx.date.timeIntervalSince($0.start)) * $0.beatsPerSecond } ?? 0)
                        // One slow breath per 4-beat bar: TIDAL gives the tempo but not where the beats fall.
                        let breath = 0.5 - 0.5 * cos(b * .pi / 2)
                        ZStack {
                            halo(glow.primary.halo(light: light), opacity: (light ? 0.42 : 0.6) + 0.06 * breath,
                                 at: UnitPoint(x: 0.2 + 0.08 * sin(b * 0.11), y: 0),
                                 radius: max(w * 0.86, g.size.height * 0.35) * (1 + 0.06 * breath))
                            halo(glow.secondary.halo(light: light), opacity: (light ? 0.45 : 0.5) + 0.06 * breath,
                                 at: UnitPoint(x: 1 - 0.08 * sin(b * 0.09), y: 0.18 + 0.03 * cos(b * 0.13)),
                                 radius: w * 0.65 * (1 + 0.06 * breath))
                        }
                    }
                }
                // A new identity per cover, so a cover change crossfades instead of swapping in place.
                .id(glow)
                .transition(.opacity)
            }
        }
        .ignoresSafeArea()
        .animation(.easeInOut(duration: 0.8), value: glow)
        .onChange(of: moving, initial: true) { fold() }
        .onChange(of: bpm) { fold() }
        .task(id: url) {
            // The old glow stays up while the new cover loads, so covers crossfade instead of flashing.
            var next: CoverGlow?
            if let url, let img = await ImageStore.shared.image(CoverURL.sized(url, pixels: 160)) {
                next = await Task.detached { CoverGlow(img) }.value
            }
            // A load for the previous cover can finish after this task was replaced.
            if !Task.isCancelled { glow = next }
        }
    }

    private func halo(_ color: Color, opacity: Double, at center: UnitPoint, radius: CGFloat) -> some View {
        RadialGradient(colors: [color.opacity(opacity), color.opacity(0)], center: center, startRadius: 0, endRadius: radius)
    }

    /// Clamped so very fast or very slow tracks still move calmly; unknown tempo moves like 100 BPM.
    private static func beatsPerSecond(_ bpm: Double?) -> Double { min(max(bpm ?? 100, 60), 160) / 60 }

    /// Banks the beats played so far at the tempo they ran at, then restarts the clock if still moving.
    private func fold() {
        if let run { beats += Date.now.timeIntervalSince(run.start) * run.beatsPerSecond }
        run = moving ? (Date.now, Self.beatsPerSecond(bpm)) : nil
    }
}

/// The cover's two strongest hues. Pixels are averaged only within a 30° hue band: averaging
/// the whole cover turns opposite colours (teal and coral) into mud.
struct CoverGlow: Hashable, Sendable {
    struct Tone: Hashable {
        var r, g, b: Double

        private var brightest: Double { max(r, g, b) }

        /// The same hue with its strongest channel at `level` and `saturation` as the ceiling.
        private func at(_ level: Double, saturation: Double) -> Color {
            guard brightest > 0 else { return Color(white: level) }
            let own = 1 - min(r, g, b) / brightest
            let k = own > saturation ? saturation / own : 1
            func channel(_ c: Double) -> Double { level * (1 - (1 - c / brightest) * k) }
            return Color(red: channel(r), green: channel(g), blue: channel(b))
        }

        /// Capped in dark mode, so white text stays legible over a yellow or white cover's halo.
        func halo(light: Bool) -> Color { light ? Color(red: r, green: g, blue: b) : at(min(brightest, 0.6), saturation: 1) }
        /// The page behind the halo.
        func ground(light: Bool) -> Color { light ? at(0.96, saturation: 0.16) : at(0.22, saturation: 0.62) }
    }

    let primary: Tone
    let secondary: Tone

    init?(_ image: UIImage) {
        guard let cg = image.cgImage else { return nil }
        let side = 32
        var px = [UInt8](repeating: 0, count: side * side * 4)
        let drawn = px.withUnsafeMutableBytes { buf -> Bool in
            guard let ctx = CGContext(data: buf.baseAddress, width: side, height: side, bitsPerComponent: 8,
                                      bytesPerRow: side * 4, space: CGColorSpace(name: CGColorSpace.sRGB)!,
                                      bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return false }
            ctx.interpolationQuality = .medium
            ctx.draw(cg, in: CGRect(x: 0, y: 0, width: side, height: side))
            return true
        }
        guard drawn else { return nil }

        var mean = Tone(r: 0, g: 0, b: 0)
        var bands = [(area: Double, weight: Double, r: Double, g: Double, b: Double)](repeating: (0, 0, 0, 0, 0), count: 12)
        for i in stride(from: 0, to: px.count, by: 4) {
            let r = Double(px[i]) / 255, g = Double(px[i + 1]) / 255, b = Double(px[i + 2]) / 255
            mean.r += r; mean.g += g; mean.b += b
            let hi = max(r, g, b), chroma = hi - min(r, g, b)
            // Greys, whites and blacks carry no hue to glow with.
            guard chroma > 0.15 else { continue }
            var hue = hi == r ? (g - b) / chroma : hi == g ? (b - r) / chroma + 2 : (r - g) / chroma + 4
            if hue < 0 { hue += 6 }
            let band = Int(hue * 2) % 12
            // Averaged by chroma, so the tone comes from the band's vivid pixels.
            bands[band].area += 1
            bands[band].weight += chroma
            bands[band].r += r * chroma
            bands[band].g += g * chroma
            bands[band].b += b * chroma
        }

        // Ranked by area, not vividness, so a small bright sun does not colour a purple cover's page.
        // Half of each neighbour counts too: a gradient spreads one colour over several bands.
        let score = bands.indices.map { i in
            let area = bands[i].area + 0.5 * (bands[(i + 11) % 12].area + bands[(i + 1) % 12].area)
            // Orange and yellow turn into brown on a dark page, so they lead only where little else is.
            return i == 1 || i == 2 ? area / 2 : area
        }
        let ranked = bands.indices.filter { bands[$0].area > 0 }.sorted { score[$0] > score[$1] }
        guard let first = ranked.first else {
            // A nearly black, white or grey cover: its average, lifted so that it still lights the page.
            let hi = max(mean.r, mean.g, mean.b, 0.001)
            func lifted(_ level: Double) -> Tone { Tone(r: mean.r / hi * level, g: mean.g / hi * level, b: mean.b / hi * level) }
            primary = lifted(0.42)
            secondary = lifted(0.3)
            return
        }
        let apart = { (a: Int) in min(abs(a - first), 12 - abs(a - first)) >= 2 }
        let second = ranked.first(where: apart) ?? ranked.dropFirst().first ?? first
        func tone(_ i: Int) -> Tone {
            let x = bands[i]
            return Tone(r: x.r / x.weight, g: x.g / x.weight, b: x.b / x.weight)
        }
        primary = tone(first)
        secondary = tone(second)
    }
}

/// In-memory artist data so artist pages open instantly.
@MainActor enum ArtistCache {
    static var overviews: [String: ArtistOverview] = [:]
    private static var fetchedAt: [String: Date] = [:]
    static var hints: [String: (name: String, picture: String?)] = [:]
    private static let ttl: TimeInterval = 5 * 60
    static func hint(_ id: String, _ name: String, _ picture: String?) { hints[id] = (name, picture) }
    static func putOverview(_ id: String, _ overview: ArtistOverview) {
        overviews[id] = overview
        fetchedAt[id] = Date()
    }
    static func isFresh(_ id: String) -> Bool {
        guard overviews[id] != nil, let at = fetchedAt[id] else { return false }
        return Date().timeIntervalSince(at) < ttl
    }
    static func clear() {
        overviews = [:]
        fetchedAt = [:]
    }
}

/// Opens immediately (header from the cached overview or the tapped row), then loads in the background.
struct ArtistView: View {
    let id: String
    @Environment(Player.self) private var player
    @State private var overview: ArtistOverview?
    @State private var error: String?
    @State private var moreTracks: [Track] = []
    @State private var morePager: TopTracksPager?
    @State private var canShowMore = true
    @State private var loadingMore = false

    private static let morePage: UInt32 = 10

    var body: some View {
        let a = overview?.artist
        let name = a?.name ?? ArtistCache.hints[id]?.name ?? ""
        let pic = [a?.pictureUrl, ArtistCache.hints[id]?.picture].compactMap { $0 }.first { !$0.isEmpty }
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                ArtistHeader(id: id, name: name, picture: pic)

                if let error, overview == nil {
                    ErrorBanner(text: error).padding(16)
                    Button("Retry") { self.error = nil; Task { await load() } }.buttonStyle(.glass).frame(maxWidth: .infinity)
                } else if let o = overview {
                    let top = o.topTracks + moreTracks
                    if !top.isEmpty {
                        header("Top Tracks")
                        PlayShuffleButtons(
                            play: { if player.shuffle { player.setShuffle(false) }; player.play(top, from: o.artist.name) },
                            shuffle: { player.playShuffled(top, from: o.artist.name) },
                            compact: true
                        )
                        .padding(.horizontal, 16).padding(.bottom, 8)
                        ForEach(top.indices, id: \.self) { i in
                            let t = top[i]
                            VStack(spacing: 0) {
                                Button { player.play(top, startAt: i, from: o.artist.name) } label: {
                                    TrackRow(track: t, coverSize: 56).frame(minHeight: 72)
                                }
                                .buttonStyle(.plain)
                                .trackMenu(t)
                                if i < top.count - 1 { Divider().padding(.leading, 68) }
                            }
                            .padding(.horizontal, 16)
                        }
                        if canShowMore {
                            Button { Task { await showMore(after: top) } } label: {
                                if loadingMore { ProgressView() } else { Text("Show More") }
                            }
                            .buttonStyle(.glass)
                            .disabled(loadingMore)
                            .frame(maxWidth: .infinity)
                            .padding(.top, 8)
                        }
                    }
                    if !o.albums.isEmpty {
                        header("Albums")
                        AlbumShelf(albums: o.albums).contentMargins(.horizontal, 16, for: .scrollContent)
                    }
                    if !o.artist.bio.isEmpty {
                        header("About")
                        BioText(text: o.artist.bio).padding(.horizontal, 16)
                    }
                } else {
                    // One lazy item: as separate rows their ids 0..<6 matched the track rows'
                    // index ids, and LazyVStack kept showing the skeletons in their place.
                    VStack(spacing: 0) { ForEach(0..<6, id: \.self) { _ in RowSkeleton().padding(.horizontal, 16) } }
                }
            }
        }
        // The photo runs up behind the bar; without one the header starts below it.
        .ignoresSafeArea(edges: pic == nil ? [] : .top)
        .scrollEdgeEffectStyle(.soft, for: .all)
        .background { CoverBackdrop(url: pic).ignoresSafeArea() }
        .task { await load() }
    }

    private func header(_ t: String) -> some View {
        Text(t).font(.title2.bold()).padding(.horizontal, 16).padding(.top, 24).padding(.bottom, 10)
    }

    private func load() async {
        if let o = ArtistCache.overviews[id] {
            overview = o
            if ArtistCache.isFresh(id) { return }
        }
        do {
            let o = try await artistOverview(id: id)
            ArtistCache.putOverview(id, o)
            // The extra tracks were picked against the old list.
            if overview.map({ $0.topTracks.map(\.id) }) != o.topTracks.map(\.id) {
                moreTracks = []; morePager = nil; canShowMore = true
            }
            overview = o
        } catch {
            if overview == nil { self.error = friendlyMessage(error) }
        }
    }

    /// Appends the next page of top tracks; hides the button at the end.
    private func showMore(after shown: [Track]) async {
        loadingMore = true
        defer { loadingMore = false }
        do {
            let pager = morePager ?? artistTopTracksPager(id: id, shown: shown.map(\.id))
            morePager = pager
            let page = try await pager.next(limit: Self.morePage)
            guard morePager === pager else { return }
            moreTracks += page
            canShowMore = !pager.isDone()
        } catch {
            Chrome.shared.flash(friendlyMessage(error))
        }
    }
}

/// The artist's photo from edge to edge, fading into the page under the name. It stretches when pulled down.
private struct ArtistHeader: View {
    let id: String
    let name: String
    let picture: String?

    var body: some View {
        if let picture {
            Color.clear
                .aspectRatio(0.92, contentMode: .fit)
                .overlay { CachedImage(url: picture, kind: .artist) }
                .clipped()
                .mask {
                    LinearGradient(stops: [.init(color: .black, location: 0.5), .init(color: .black.opacity(0.35), location: 0.8), .init(color: .clear, location: 1)],
                                   startPoint: .top, endPoint: .bottom)
                }
                .visualEffect { photo, g in
                    let pulled = max(g.frame(in: .scrollView).minY, 0)
                    return photo.scaleEffect(1 + pulled / max(g.size.height, 1), anchor: .bottom)
                }
                .accessibilityHidden(true)
                .overlay(alignment: .bottom) {
                    HStack(alignment: .bottom, spacing: 12) {
                        title.frame(maxWidth: .infinity, alignment: .leading)
                        FollowButton(artistId: id)
                    }
                    .padding(.horizontal, 16)
                }
        } else {
            VStack(spacing: 10) {
                Cover(url: nil, size: 180, circle: true)
                title.multilineTextAlignment(.center)
                FollowButton(artistId: id)
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, 12)
        }
    }

    @ViewBuilder private var title: some View {
        if name.isEmpty { Skeleton(width: 160, height: 28) } else {
            Text(name).font(.largeTitle.bold()).lineLimit(2).minimumScaleFactor(0.7)
        }
    }
}

/// Follow / Following: optimistic, persisted with setFavourite(.artist), reverts on error.
struct FollowButton: View {
    let artistId: String
    @State private var following: Bool?
    @State private var busy = false

    var body: some View {
        Group {
            if following == true {
                Button(action: toggle) { Label("Following", systemImage: "checkmark").font(.subheadline.weight(.semibold)).padding(.horizontal, 6) }
                    .buttonStyle(.glassProminent)
            } else {
                Button(action: toggle) { Label("Follow", systemImage: "plus").font(.subheadline.weight(.semibold)).foregroundStyle(Color.primary).padding(.horizontal, 6) }
                    .buttonStyle(.glass)
            }
        }
        .disabled(following == nil || busy)
        .animation(.snappy, value: following)
        .sensoryFeedback(.success, trigger: following == true)
        .task { following = (try? await isFavourite(kind: .artist, id: artistId)) ?? false }
    }

    private func toggle() {
        let target = !(following ?? false)
        following = target
        busy = true
        Task {
            do {
                try await setFavourite(kind: .artist, id: artistId, favourite: target)
                Chrome.shared.flash(target ? "Following" : "Unfollowed")
            } catch {
                following = !target
                Chrome.shared.flash("Couldn't update: \(friendlyMessage(error))")
            }
            busy = false
        }
    }
}

/// Horizontal carousel of albums.
struct AlbumShelf: View {
    let albums: [Album]
    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            LazyHStack(alignment: .top, spacing: 12) {
                ForEach(albums, id: \.id) { al in
                    Button { Chrome.shared.push(.album(al.id)) } label: {
                        VStack(alignment: .leading, spacing: 4) {
                            Cover(url: al.coverUrl, size: 140, radius: 10)
                            Text(al.title).font(.subheadline.weight(.semibold)).lineLimit(1)
                            Text(al.releaseDate.map { String($0.prefix(4)) } ?? al.artistLine).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                        }
                        .frame(width: 140, alignment: .leading)
                    }
                    .buttonStyle(.plain)
                }
            }
        }
    }
}

private struct BioText: View {
    let text: String
    @State private var expanded = false
    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(text).font(.subheadline).foregroundStyle(.secondary).lineLimit(expanded ? nil : 6)
            Button(expanded ? "Less" : "More") { withAnimation { expanded.toggle() } }.font(.subheadline.weight(.semibold))
        }
    }
}
