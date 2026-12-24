import CryptoKit
import ImageIO
import PhotosUI
import SwiftUI
import UIKit

enum Route: Hashable {
    case album(String)
    case playlist(String)
    case artist(String)
    case settings
    case diagnostics
    case downloads
    case leaderboard
    case collectionTracks, collectionAlbums, collectionArtists, collectionPlaylists
    case explore(path: String, title: String)
}

enum AppTab: Hashable { case discover, search, stats, collection }

/// Navigation + bottom-chrome state shared by the tabs, the custom tab bar and the miniplayer.
@MainActor @Observable
final class Chrome {
    static let shared = Chrome()

    var tab: AppTab = .discover
    var paths: [AppTab: [Route]] = [.discover: [], .search: [], .stats: [], .collection: []]
    /// Root list scrolled down: tab bar shrinks to a circle, miniplayer grows to a capsule.
    private(set) var collapsed = false
    /// Animated morph progress (0 expanded ... 1 collapsed); `Morph` derives the layout from it.
    private(set) var morphT: CGFloat = 0
    /// Set by a tap on the collapsed tab circle: a list still decelerating must not collapse
    /// the bar again. Cleared once that deceleration ends or any other scroll begins.
    @ObservationIgnored var holdsOpen = false
    func setCollapsed(_ on: Bool) {
        guard on != collapsed else { return }
        collapsed = on
        withAnimation(Morph.animation) { morphT = on ? 1 : 0 }
    }
    /// Round miniplayer is being pressed (drives its scale + glass highlight).
    var miniPressed = false
    var showPlayer = false
    /// Track waiting for the "Add to playlist" picker.
    var playlistPickerTrack: Track?
    /// Collaborative playlist invitation opened from a `sdat://` link, waiting for the join sheet.
    var joinPlaylistLink: IdentURL?
    var toast: String?

    var path: [Route] { paths[tab] ?? [] }
    var inDetail: Bool { !path.isEmpty }
    var inSettings: Bool { path.last == .settings || path.last == .diagnostics }

    func binding(_ tab: AppTab) -> Binding<[Route]> {
        Binding(get: { self.paths[tab] ?? [] }, set: { self.paths[tab] = $0 })
    }

    func push(_ r: Route) { paths[tab, default: []].append(r) }

    /// Closes every open page of `r`, in whichever tab.
    func close(_ r: Route) { paths = paths.mapValues { $0.filter { $0 != r } } }

    func flash(_ text: String) {
        toast = text
        Task { try? await Task.sleep(for: .seconds(1.6)); if toast == text { toast = nil } }
    }
}

/// The playlists the user can edit, with the changes made here.
@MainActor @Observable
final class OwnPlaylists {
    static let shared = OwnPlaylists()
    private(set) var list: [OwnPlaylist] = []
    private(set) var edits = PlaylistEdits() { didSet { list = edits.applied(to: list) } }
    private var loaded = false
    /// Changes when another account signs in.
    @ObservationIgnored private(set) var account = 0
    func ids() -> Set<String> { Set(list.map(\.id)) }
    func load(force: Bool = false) async {
        guard force || !loaded else { return }
        let asked = account
        if let l = try? await ownPlaylists(), asked == account { list = edits.applied(to: l); loaded = true }
    }
    func reset() { account &+= 1; edits = PlaylistEdits(); list = []; loaded = false }

    /// Runs a change for `account`; throws `CancellationError` if it is no longer the one signed in.
    func change<T>(as account: Int, _ request: @MainActor () async throws -> T) async throws -> T {
        guard account == self.account else { throw CancellationError() }
        do {
            let result = try await request()
            guard account == self.account else { throw CancellationError() }
            return result
        } catch {
            guard account == self.account else { throw CancellationError() }
            throw error
        }
    }

    func create(_ draft: PlaylistDraft) async throws -> OwnPlaylist {
        let new = try await change(as: account) {
            try await createPlaylist(name: draft.name, description: draft.changedDescription ?? "")
        }
        edits.create(new)
        return new
    }

    func update(_ id: String, _ draft: PlaylistDraft) async throws {
        try await change(as: account) {
            try await updatePlaylist(playlistId: id, name: draft.name, description: draft.changedDescription)
        }
        edits.update(id, name: coreTrimmed(draft.name), description: draft.changedDescription)
    }

    func delete(_ id: String) async throws {
        try await change(as: account) { try await deletePlaylist(playlistId: id) }
        edits.delete(id)
        Recents.shared.remove(playlist: id)
        Chrome.shared.close(.playlist(id))
    }
}

/// The user's TIDAL profile picture, cached across launches.
@MainActor @Observable
final class Profile {
    static let shared = Profile()
    private(set) var pictureURL: String? = UserDefaults.standard.string(forKey: "profilePicture320")
    private var loaded = false
    @ObservationIgnored private var generation = 0
    func load() async {
        guard !loaded else { return }
        if pictureURL == nil { pictureURL = UserDefaults.standard.string(forKey: "profilePicture320") }
        let gen = generation
        if let u = try? await profilePictureUrl(), gen == generation {
            loaded = true
            pictureURL = u
            UserDefaults.standard.set(u, forKey: "profilePicture320")
        }
    }

    private(set) var uploading = false

    /// Makes a picked image the TIDAL profile picture.
    func change(to item: PhotosPickerItem) async {
        guard !uploading else { return }
        uploading = true
        defer { uploading = false }
        generation &+= 1
        let gen = generation
        let picked = try? await item.loadTransferable(type: Data.self)
        guard let jpeg = await Task.detached(operation: { picked.flatMap(Profile.squareJPEG) }).value else {
            Chrome.shared.flash("Couldn't read that picture")
            return
        }
        // Signed out while the photo loaded: it must not reach the next account.
        guard gen == generation else { return }
        do {
            let url = try await setProfilePicture(jpeg: jpeg)
            guard gen == generation else { return }
            if let url {
                pictureURL = url
                UserDefaults.standard.set(url, forKey: "profilePicture320")
            } else {
                loaded = false
                await load()
            }
            Chrome.shared.flash("Profile picture changed")
        } catch {
            guard gen == generation else { return }
            let message = friendlyMessage(error)
            // The core words these for the user, such as setting up a TIDAL profile first.
            if case .Other(let detail)? = error as? FfiError { Chrome.shared.flash(detail) } else { Chrome.shared.flash(message) }
        }
    }

    /// The centred square of an image, at most 1080 px, as JPEG.
    nonisolated static func squareJPEG(_ data: Data) -> Data? {
        guard let image = UIImage(data: data) else { return nil }
        let (w, h) = (image.size.width, image.size.height)
        let side = min(w, h), scale = min(side, 1080) / side
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        return UIGraphicsImageRenderer(size: CGSize(width: side * scale, height: side * scale), format: format).jpegData(withCompressionQuality: 0.9) { _ in
            image.draw(in: CGRect(x: (side - w) / 2 * scale, y: (side - h) / 2 * scale, width: w * scale, height: h * scale))
        }
    }
}

/// Circular profile photo button (generic silhouette as a fallback). Opens Settings.
struct ProfileButton: View {
    var size: CGFloat = 44
    @State private var profile = Profile.shared
    var body: some View {
        Button { Chrome.shared.push(.settings) } label: {
            Group {
                Avatar(url: profile.pictureURL).padding(4)
            }
            .frame(width: size, height: size)
        }
        .buttonStyle(.plain)
        .glassEffect(.regular.interactive(), in: .circle)
        .task { await profile.load() }
    }
}

/// Cached favourite state for tracks, so context menus reflect it.
@MainActor @Observable
final class Favs {
    static let shared = Favs()
    private(set) var tracks: [String: Bool] = [:] { didSet { onChange?() } }
    /// Lets the player keep the lock-screen like button in sync with any change.
    @ObservationIgnored var onChange: (() -> Void)?
    @ObservationIgnored private var generation = 0
    /// Unfavourited here: TIDAL's collection list can still return them for a while.
    @ObservationIgnored private var removed: Set<String> = []
    func known(_ id: String) -> Bool? { tracks[id] }
    /// Ids from the user's favourite tracks list.
    func listed(_ ids: [String]) { for i in ids where !removed.contains(i) { tracks[i] = true } }
    func check(_ id: String) async {
        guard tracks[id] == nil else { return }
        let gen = generation
        // Still unknown: a toggle or list load during the request is newer than its answer.
        if let v = try? await isFavourite(kind: .track, id: id), gen == generation, tracks[id] == nil { tracks[id] = v }
    }
    func toggle(_ id: String) {
        let target = !(tracks[id] ?? false)
        let gen = generation
        let wasRemoved = removed.contains(id)
        tracks[id] = target
        if target { removed.remove(id) } else { removed.insert(id) }
        Task {
            do {
                try await setFavourite(kind: .track, id: id, favourite: target)
                guard gen == generation else { return }
                Chrome.shared.flash(target ? "Added to favourites" : "Removed from favourites")
            } catch {
                guard gen == generation else { return }
                tracks[id] = !target
                if wasRemoved { removed.insert(id) } else { removed.remove(id) }
                Chrome.shared.flash(friendlyMessage(error))
            }
        }
    }
    func reset() { generation &+= 1; tracks = [:]; removed = [] }
    /// Bumped when the favourites changed outside the app, so the pages listing them load again.
    private(set) var revision = 0
    func forget() { reset(); revision &+= 1 }
}

/// Memory-cached image loader with request coalescing (Discover canvas, covers, artwork).
/// Takes remote URLs and `file://` URLs of downloaded covers.
final class ImageStore: @unchecked Sendable {
    static let shared = ImageStore()
    private let cache = NSCache<NSString, UIImage>()
    private var tasks: [String: Task<UIImage?, Never>] = [:]
    private let lock = NSLock()
    private let session: URLSession = {
        let c = URLSessionConfiguration.default
        c.urlCache = URLCache(memoryCapacity: 32 << 20, diskCapacity: 256 << 20)
        c.requestCachePolicy = .returnCacheDataElseLoad
        c.httpMaximumConnectionsPerHost = 8
        return URLSession(configuration: c)
    }()

    init() {
        cache.countLimit = 600
        cache.totalCostLimit = 64 << 20
    }

    func cached(_ url: String) -> UIImage? { cache.object(forKey: url as NSString) }

    /// `maxPixel` decodes a downsampled copy: a saved cover is the largest rendition, and
    /// keeping its full bitmap cached for a 44 pt row costs megabytes each.
    func image(_ url: String, maxPixel: Int? = nil) async -> UIImage? {
        let key = maxPixel.map { "\(url) \($0)" } ?? url
        if let i = cached(key) { return i }
        // Scoped locking (async-safe): dedupe in-flight downloads per URL.
        let task: Task<UIImage?, Never> = lock.withLock {
            if let t = tasks[key] { return t }
            let t = Task.detached(priority: .userInitiated) { [session] in
                guard let u = URL(string: url) else { return nil as UIImage? }
                let data: Data?
                if u.isFileURL { data = try? Data(contentsOf: u) } else { data = try? await session.data(from: u).0 }
                guard let data else { return nil as UIImage? }
                if let maxPixel {
                    let opts: [CFString: Any] = [
                        kCGImageSourceCreateThumbnailFromImageAlways: true,
                        kCGImageSourceCreateThumbnailWithTransform: true,
                        kCGImageSourceShouldCacheImmediately: true,
                        kCGImageSourceThumbnailMaxPixelSize: maxPixel,
                    ]
                    guard let src = CGImageSourceCreateWithData(data as CFData, nil),
                          let cg = CGImageSourceCreateThumbnailAtIndex(src, 0, opts as CFDictionary) else { return nil as UIImage? }
                    return UIImage(cgImage: cg)
                }
                guard let img = UIImage(data: data) else { return nil as UIImage? }
                return img.preparingForDisplay() ?? img
            }
            tasks[key] = t
            return t
        }
        let img = await task.value
        lock.withLock { tasks[key] = nil }
        if let img {
            let cost = img.cgImage.map { $0.bytesPerRow * $0.height } ?? 0
            cache.setObject(img, forKey: key as NSString, cost: cost)
        }
        return img
    }

    func prefetch(_ url: String) {
        guard cached(url) == nil else { return }
        Task { _ = await image(url) }
    }

    /// Downloads into the disk cache only, without decoding: covers for a later launch.
    func warm(_ urls: [String]) {
        for u in urls.compactMap(URL.init(string:)) {
            Task.detached(priority: .utility) { [session] in _ = try? await session.data(from: u) }
        }
    }
}

/// Bounded disk cache for looping animated cover videos (MP4), with in-flight coalescing.
final class CoverVideoStore: @unchecked Sendable {
    static let shared = CoverVideoStore()
    private static let maxBytes: Int64 = 64 << 20
    private let lock = NSLock()
    private var tasks: [String: Task<URL?, Never>] = [:]
    private var writes = 0
    private let session: URLSession = {
        let c = URLSessionConfiguration.default
        c.urlCache = nil
        c.httpMaximumConnectionsPerHost = 4
        return URLSession(configuration: c)
    }()
    private let dir: URL = {
        let d = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("cover_videos", isDirectory: true)
        try? FileManager.default.createDirectory(at: d, withIntermediateDirectories: true)
        return d
    }()

    private func fileURL(for url: URL) -> URL {
        let digest = SHA256.hash(data: Data(url.absoluteString.utf8))
        let name = digest.map { String(format: "%02x", $0) }.joined()
        return dir.appendingPathComponent("\(name).mp4")
    }

    func cachedURL(for url: URL) -> URL? {
        if url.isFileURL { return url }
        let file = fileURL(for: url)
        guard FileManager.default.fileExists(atPath: file.path) else { return nil }
        try? FileManager.default.setAttributes([.modificationDate: Date()], ofItemAtPath: file.path)
        return file
    }

    func localURL(for url: URL) async -> URL? {
        if let local = cachedURL(for: url) { return local }
        let key = url.absoluteString
        let cacheDir = dir
        let dst = fileURL(for: url)
        let task: Task<URL?, Never> = lock.withLock {
            if let existing = tasks[key] { return existing }
            let t = Task.detached(priority: .utility) { [session] in
                guard let (data, response) = try? await session.data(from: url),
                      (response as? HTTPURLResponse).map({ (200..<300).contains($0.statusCode) }) ?? false,
                      !data.isEmpty, Int64(data.count) <= Self.maxBytes else { return nil as URL? }
                do {
                    try FileManager.default.createDirectory(at: cacheDir, withIntermediateDirectories: true)
                    try data.write(to: dst, options: .atomic)
                    return dst
                } catch {
                    return nil
                }
            }
            tasks[key] = t
            return t
        }
        let saved = await task.value
        let shouldPrune: Bool = lock.withLock {
            tasks[key] = nil
            guard saved != nil else { return false }
            writes += 1
            return writes % 16 == 1
        }
        if shouldPrune {
            let cacheDir = dir
            Task.detached(priority: .background) { Self.prune(dir: cacheDir) }
        }
        return saved
    }

    func clear() {
        let fm = FileManager.default
        if let files = try? fm.contentsOfDirectory(at: dir, includingPropertiesForKeys: nil) {
            for f in files { try? fm.removeItem(at: f) }
        }
    }

    private static func prune(dir: URL) {
        let fm = FileManager.default
        let keys: [URLResourceKey] = [.fileSizeKey, .contentModificationDateKey]
        guard let urls = try? fm.contentsOfDirectory(at: dir, includingPropertiesForKeys: keys) else { return }
        var items: [(url: URL, size: Int64, date: Date)] = []
        var total: Int64 = 0
        for u in urls {
            guard let vals = try? u.resourceValues(forKeys: Set(keys)),
                  let size = vals.fileSize else { continue }
            let s = Int64(size)
            total += s
            items.append((u, s, vals.contentModificationDate ?? .distantPast))
        }
        guard total > maxBytes else { return }
        items.sort { $0.date < $1.date }
        for item in items where total > maxBytes {
            try? fm.removeItem(at: item.url)
            total -= item.size
        }
    }
}

/// Profile photo, or a generic person silhouette when the account has none.
struct Avatar: View {
    let url: String?
    var body: some View {
        if let url {
            CachedImage(url: url, kind: .profile).clipShape(.circle)
        } else {
            Circle().fill(Color(white: 0.22))
                .overlay { AvatarSilhouette().fill(Color(white: 0.62)) }
                .clipShape(.circle)
        }
    }
}

/// Head and shoulders; the avatar circle cuts the shoulders off.
struct AvatarSilhouette: Shape {
    func path(in r: CGRect) -> Path {
        let w = r.width, h = r.height
        var p = Path()
        p.addEllipse(in: CGRect(x: r.minX + w * 0.32, y: r.minY + h * 0.18, width: w * 0.36, height: h * 0.36))
        p.addEllipse(in: CGRect(x: r.minX + w * 0.14, y: r.minY + h * 0.62, width: w * 0.72, height: h * 0.64))
        return p
    }
}

extension Profile {
    func reset() {
        generation &+= 1
        pictureURL = nil
        loaded = false
        UserDefaults.standard.removeObject(forKey: "profilePicture320")
    }
}

extension ImageStore {
    func clear() {
        cache.removeAllObjects()
        session.configuration.urlCache?.removeAllCachedResponses()
        CoverVideoStore.shared.clear()
    }
}
