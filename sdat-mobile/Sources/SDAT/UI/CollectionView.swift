import SwiftUI

struct CollectionView: View {
    @Environment(Recents.self) private var local
    @State private var own = OwnPlaylists.shared
    @State private var recents: [RecentItem] = []
    @State private var recentsError: String?

    private let cols = [GridItem(.flexible(), spacing: 14), GridItem(.flexible(), spacing: 14)]

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                Grid(horizontalSpacing: 10, verticalSpacing: 10) {
                    GridRow {
                        tile("Playlists", "music.note.list", .collectionPlaylists)
                        tile("Albums", "square.stack", .collectionAlbums)
                    }
                    GridRow {
                        tile("Tracks", "music.note", .collectionTracks)
                        tile("Artists", "music.microphone", .collectionArtists)
                    }
                    GridRow { tile("Downloads", "arrow.down.circle", .downloads).gridCellColumns(2) }
                }
                .padding(.horizontal, 16).padding(.top, 8)

                Text("Recent activity").font(.title2.bold())
                    .padding(.horizontal, 16).padding(.top, 28).padding(.bottom, 12)
                if let recentsError, tiles.isEmpty { ErrorBanner(text: recentsError).padding(.horizontal, 16) }
                LazyVGrid(columns: cols, spacing: 18) {
                    ForEach(tiles, id: \.self) { t in
                        Button { Chrome.shared.push(t.route) } label: { RecentTile(item: t) }
                            .buttonStyle(.plain)
                    }
                }
                .padding(.horizontal, 16)
            }
        }
        .collapsesChrome()
        .navigationTitle("My Collection")
        .scrollEdgeEffectStyle(.soft, for: .all)
        .profileToolbar()
        .refreshable { await load() }
        .task { if recents.isEmpty { await load() } }
    }

    struct Tile: Hashable {
        var title, subtitle: String
        var cover: String?
        var round: Bool
        var route: Route
    }

    private var tiles: [Tile] {
        history.compactMap { tile -> Tile? in
            guard case .playlist(let id) = tile.route else { return tile }
            guard !own.edits.deleted.contains(id) else { return nil }
            var tile = tile
            tile.title = own.edits.names[id] ?? tile.title
            return tile
        }
    }

    /// TIDAL listening history, falling back to what was opened on this device.
    private var history: [Tile] {
        let localTiles = local.items.map {
            Tile(title: $0.title, subtitle: $0.subtitle, cover: $0.coverUrl, round: false,
                 route: $0.kind == .album ? .album($0.id) : .playlist($0.id))
        }
        if !recents.isEmpty {
            let remote: [Tile] = recents.map { r in
                let route: Route = switch r.kind {
                case .album: .album(r.id)
                case .artist: .artist(r.id)
                case .playlist, .mix: .playlist(r.id)
                }
                return Tile(title: r.title, subtitle: r.subtitle, cover: r.coverUrl, round: r.kind == .artist, route: route)
            }
            // TIDAL history first, then anything opened on this device that it doesn't list.
            let known = Set(remote.map(\.route))
            return remote + localTiles.filter { !known.contains($0.route) }
        }
        return localTiles
    }

    private func load() async {
        do { recents = try await SDAT.recents(); recentsError = nil } catch { recentsError = friendlyMessage(error) }
    }

    private func tile(_ title: String, _ icon: String, _ r: Route) -> some View {
        Button { Chrome.shared.push(r) } label: {
            HStack(spacing: 12) {
                Image(systemName: icon).font(.title3.weight(.medium)).foregroundStyle(.blue).frame(width: 28)
                Text(title).font(.headline)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 14)
            .frame(maxWidth: .infinity, minHeight: 60)
            .background(Color.primary.opacity(0.08), in: .rect(cornerRadius: 16))
            .contentShape(.rect(cornerRadius: 16))
        }
        .buttonStyle(.plain)
    }
}

private struct RecentTile: View {
    let item: CollectionView.Tile
    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Cover(url: item.cover, radius: 10, circle: item.round)
            Text(item.title).font(.subheadline.weight(.semibold)).lineLimit(1)
            if !item.subtitle.isEmpty {
                Text(item.subtitle).font(.caption).foregroundStyle(.secondary).lineLimit(1)
            }
        }
    }
}

/// The rows of a list that loads page by page, and what comes after them.
struct PageList<Item, Row: View>: View {
    let title: String
    let shown: [Item]
    /// Changes with every page.
    let loaded: Int
    let end: ListEnd
    let header: AnyView?
    let more: () async -> Void
    let retry: () -> Void
    @ViewBuilder let row: ([Item], Int) -> Row

    var body: some View {
        List {
            if let header { header.listRowSeparator(.hidden) }
            ForEach(shown.indices, id: \.self) { i in
                row(shown, i).onAppear { if i >= shown.count - 5 { Task { await more() } } }
            }
            switch end {
            case .failed(let message):
                VStack(alignment: .leading, spacing: 8) {
                    ErrorBanner(text: message)
                    Button("Retry", action: retry).buttonStyle(.glass)
                }
            case .loading:
                // Keyed on the page: one whose rows are all filtered out shows no row to ask for the next.
                ProgressView().frame(maxWidth: .infinity).task(id: loaded) { await more() }
            case .empty:
                ContentUnavailableView("Nothing here yet", systemImage: "tray")
            case .none:
                EmptyView()
            }
        }
        .listStyle(.plain)
        .collapsesChrome()
        .navigationTitle(title)
        .scrollEdgeEffectStyle(.soft, for: .all)
    }
}

/// Generic infinite list over a tonearm pager; errors are shown, not swallowed.
struct Paged<Pager, Item, Row: View>: View {
    let title: String
    let makePager: () -> Pager
    let nextPage: (Pager) async throws -> [Item]?
    var onLoaded: (([Item]) -> Void)? = nil
    /// What to show of the loaded items.
    var present: (([Item]) -> [Item])? = nil
    var header: AnyView? = nil
    @ViewBuilder let row: ([Item], Int) -> Row
    @State private var pager: Pager?
    @State private var items: [Item] = []
    @State private var done = false
    @State private var loading = false
    @State private var error: String?

    var body: some View {
        let shown = present?(items) ?? items
        PageList(title: title, shown: shown, loaded: items.count,
                 end: ListEnd(error: error, done: done, isEmpty: shown.isEmpty), header: header,
                 more: more, retry: { error = nil; Task { await more() } }, row: row)
    }

    private func more() async {
        guard !loading, !done, error == nil else { return }
        loading = true
        defer { loading = false }
        let p = pager ?? makePager()
        pager = p
        do {
            if let page = try await nextPage(p), !page.isEmpty { items += page; onLoaded?(items) } else { done = true }
        } catch { self.error = friendlyMessage(error) }
    }
}

struct PagedTracks: View {
    let title: String
    let makePager: () -> TrackPager
    @Environment(Player.self) private var player
    @State private var loaded: [Track] = []

    var body: some View {
        Paged(title: title, makePager: makePager, nextPage: { try await $0.nextPage() }, onLoaded: { loaded = $0 },
              header: loaded.isEmpty ? nil : AnyView(PlayShuffleButtons(
            play: { player.shuffle ? player.setShuffle(false) : (); player.play(loaded, from: title) },
            shuffle: { player.playShuffled(loaded, from: title) }
        ))) { items, i in
            Button { player.play(items, startAt: i, from: title) } label: { TrackRow(track: items[i]) }
                .buttonStyle(.plain)
                .trackMenu(items[i])
        }
    }
}

/// The favourite songs, with their sort control and genre chips.
struct FavouriteSongsPage: View {
    @State private var songs = FavouriteSongs(order: Preferences.shared.trackSort)

    var body: some View {
        FavouriteTrackList(songs: songs)
            .id(ObjectIdentifier(songs))
            .toolbar {
                SortMenu(order: songs.order, standard: .newest) { order in
                    Preferences.shared.trackSort = order
                    songs = FavouriteSongs(order: order, genre: songs.genre, chips: songs.chips)
                }
            }
    }
}

private struct FavouriteTrackList: View {
    let songs: FavouriteSongs
    @Environment(Player.self) private var player
    private let title = "Tracks"

    var body: some View {
        let shown = songs.shown
        PageList(title: title, shown: shown, loaded: songs.pages,
                 end: ListEnd(error: songs.error, done: songs.done, isEmpty: shown.isEmpty),
                 header: shown.isEmpty && songs.chips.isEmpty ? nil : AnyView(header(shown)),
                 more: songs.more, retry: { songs.clearError(); Task { await songs.more() } }) { items, i in
            Button { player.play(items, startAt: i, from: title) } label: { TrackRow(track: items[i]) }
                .buttonStyle(.plain)
                .trackMenu(items[i])
        }
        .task(id: songs.filling) { await songs.fill() }
    }

    private func header(_ shown: [Track]) -> some View {
        VStack(spacing: 8) {
            if !songs.chips.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    GlassEffectContainer(spacing: 8) { HStack(spacing: 8) {
                        ForEach(songs.chips, id: \.id) { g in
                            Chip(title: g.name, selected: g.id == songs.genre?.id) { songs.toggle(g) }
                        }
                    } }
                    .padding(.horizontal, 16).padding(.vertical, 8)
                }
            }
            if !shown.isEmpty {
                PlayShuffleButtons(
                    play: { player.shuffle ? player.setShuffle(false) : (); player.play(shown, from: title) },
                    shuffle: { player.playShuffled(shown, from: title) }
                )
                .padding(.horizontal, 16)
            }
        }
        .listRowInsets(EdgeInsets(top: 0, leading: 0, bottom: 8, trailing: 0))
    }
}

/// A list of the collection with its sort control. Another order is another list, so late answers of the old one go nowhere.
struct SortedList<Order: ListOrder, Content: View>: View {
    let saved: ReferenceWritableKeyPath<Preferences, Order?>
    @ViewBuilder let list: (Order?) -> Content

    var body: some View {
        let order = Preferences.shared[keyPath: saved]
        list(order)
            .id(order)
            .toolbar { SortMenu(order: order, standard: .newest) { Preferences.shared[keyPath: saved] = $0 } }
    }
}

struct SortMenu<Order: ListOrder>: View {
    let order: Order?
    /// What the list is in without an order; `nil` for a playlist, whose own order is no field.
    let standard: Order?
    let pick: (Order?) -> Void

    var body: some View {
        let current = order ?? standard
        Menu {
            if standard == nil {
                Toggle("Playlist Order", isOn: Binding(get: { order == nil }, set: { _ in if order != nil { pick(nil) } }))
            }
            ForEach(Order.Field.choices, id: \.field) { choice in
                // Toggles, since a picker does not tell that the chosen field was picked again.
                Toggle(isOn: Binding(
                    get: { current?.by == choice.field },
                    set: { _ in pick(Order.picking(choice.field, from: order, standard: standard)) }
                )) {
                    Text(choice.label)
                    if let current, current.by == choice.field {
                        Text(current.direction == .ascending ? "Ascending" : "Descending")
                    }
                }
            }
        } label: { Image(systemName: "arrow.up.arrow.down") }
        .accessibilityLabel("Sort")
    }
}

struct PagedAlbums: View {
    let title: String
    let makePager: () -> AlbumPager
    var body: some View {
        Paged(title: title, makePager: makePager, nextPage: { try await $0.nextPage() }) { items, i in
            NavigationLink(value: Route.album(items[i].id)) {
                MediaRow(title: items[i].title, subtitle: items[i].artistLine, cover: items[i].coverUrl)
            }
        }
    }
}

struct PagedArtists: View {
    let title: String
    let makePager: () -> ArtistPager
    var body: some View {
        Paged(title: title, makePager: makePager, nextPage: { try await $0.nextPage() }) { items, i in
            NavigationLink(value: Route.artist(items[i].id)) {
                MediaRow(title: items[i].name, subtitle: "", cover: items[i].pictureUrl, round: true)
            }
            .onAppear { ArtistCache.hint(items[i].id, items[i].name, items[i].pictureUrl) }
        }
    }
}

struct PagedPlaylists: View {
    let title: String
    let makePager: () -> PlaylistPager
    /// Starts with the playlists created here that TIDAL does not list yet.
    var withCreated = false
    var body: some View {
        let edits = OwnPlaylists.shared.edits
        Paged(title: title, makePager: makePager, nextPage: { try await $0.nextPage() },
              present: { edits.applied(to: $0, withCreated: withCreated) }) { items, i in
            NavigationLink(value: Route.playlist(items[i].id)) {
                MediaRow(title: items[i].title, subtitle: items[i].creator ?? "", cover: items[i].coverUrl)
            }
        }
    }
}

/// Play (prominent, in the text colour so that it goes with any cover's tint) + Shuffle (glass).
struct PlayShuffleButtons: View {
    let play: () -> Void
    let shuffle: () -> Void
    /// Small buttons (artist Top Tracks); album and playlist pages keep the large ones.
    var compact = false
    var body: some View {
        GlassEffectContainer(spacing: 12) {
            HStack(spacing: 12) {
                Button(action: play) {
                    HStack(spacing: 6) { Image(systemName: "play.fill"); Text("Play") }.font(compact ? .subheadline.weight(.semibold) : .headline).foregroundStyle(Color(.systemBackground)).frame(maxWidth: .infinity, minHeight: compact ? 28 : 34)
                }
                .buttonStyle(.glassProminent)
                .tint(.primary)
                Button(action: shuffle) {
                    HStack(spacing: 6) { Image(systemName: "shuffle"); Text("Shuffle") }.font(compact ? .subheadline.weight(.semibold) : .headline).foregroundStyle(Color.primary).frame(maxWidth: .infinity, minHeight: compact ? 28 : 34)
                }
                .buttonStyle(.glass)
            }
            .controlSize(compact ? .small : .large)
        }
    }
}
