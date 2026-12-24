import Foundation

/// Warm-up after a fresh sign-in (never on launch): builds a varied Discover pool
/// (saved to discover.json, deduplicated by track, album and cover) and a first look at
/// the user's library (first pages + their covers in ImageStore), in parallel.
/// Weighted progress: Discover 50, playlists 15, albums 15, favourites/artists 10,
/// cover prefetch 10. Each step has its own timeout; failures count as done; 25 s cap.
@MainActor @Observable
final class Boot {
    static let shared = Boot()
    private(set) var active = false
    private var parts: [String: Double] = [:]
    private static let weights: [String: Double] = ["discover": 0.5, "playlists": 0.15, "albums": 0.15, "favs": 0.1, "covers": 0.1]
    var progress: Double { Self.weights.reduce(0) { $0 + $1.value * min(1, parts[$1.key] ?? 0) } }

    /// Distinct covers wanted before Discover counts as ready.
    static let targetCovers = 100

    @ObservationIgnored private var covers: [String] = []
    @ObservationIgnored private var run: Task<Void, Never>?

    func start() {
        run?.cancel()
        parts = [:]; covers = []
        active = true
        run = Task { await warmUp() }
    }

    func cancel() {
        run?.cancel()
        run = nil
        active = false
    }

    // A cancelled run (timed out, or replaced by a new start()) must not write into the next one.
    private func set(_ k: String, _ f: Double) { if !Task.isCancelled, f > (parts[k] ?? 0) { parts[k] = f } }  // monotonic

    private func warmUp() async {
        await Self.timed(25) {
            async let discoverDone: Void = self.runStep("discover", timeout: 15) { await self.discover() }
            async let libraryAndCovers: Void = self.runLibraryAndCovers()
            await discoverDone
            await libraryAndCovers
        }
        guard !Task.isCancelled else { return }
        for k in Self.weights.keys { set(k, 1) }
        try? await Task.sleep(for: .milliseconds(350))   // let the ring visibly reach 100%
        guard !Task.isCancelled else { return }
        active = false
    }

    private func runStep(_ k: String, timeout: Double, _ op: @escaping @MainActor () async -> Void) async {
        await Self.timed(timeout, op)
        set(k, 1)
    }

    private func runLibraryAndCovers() async {
        await Self.timed(10) {
            async let playlists: Void = self.runStep("playlists", timeout: 8) {
                if let p = try? await collectionPlaylists().nextPage() { self.addCovers(p.prefix(24).map(\.coverUrl)) }
            }
            async let albums: Void = self.runStep("albums", timeout: 8) {
                if let a = try? await collectionAlbums().nextPage() { self.addCovers(a.prefix(24).map(\.coverUrl)) }
            }
            async let favs: Void = self.runStep("favs", timeout: 8) {
                async let t = try? collectionTracks().nextPage()
                async let a = try? collectionArtists().nextPage()
                if let t = await t { Favs.shared.listed(t.map(\.id)) }
                if let a = await a { self.addCovers(a.prefix(24).map(\.pictureUrl)) }
            }
            await playlists
            await albums
            await favs
        }
        // Cover prefetch once the library lists are in (or timed out).
        guard !Task.isCancelled else { return }
        var seen = Set<String>()
        let list = covers.map { CoverURL.sized($0, points: 52) }.filter { seen.insert($0).inserted }
        await Self.timed(6) {
            var n = 0
            await withTaskGroup(of: Void.self) { g in
                var idx = 0
                let concurrency = min(6, list.count)
                while idx < concurrency {
                    let u = list[idx]
                    idx += 1
                    g.addTask { _ = await ImageStore.shared.image(u) }
                }
                for await _ in g {
                    n += 1
                    self.set("covers", Double(n) / Double(max(list.count, 1)))
                    if idx < list.count, !Task.isCancelled {
                        let u = list[idx]
                        idx += 1
                        g.addTask { _ = await ImageStore.shared.image(u) }
                    }
                }
            }
        }
        set("covers", 1)
    }

    private func addCovers(_ urls: [String?]) { if !Task.isCancelled { covers += urls.compactMap { $0 } } }

    /// Same source and dedupe as DiscoverView.load, but continues until the pool is varied.
    private func discover() async {
        let epoch = DiscoverCache.epoch
        guard let mixes = try? await homeMixes() else { return }
        let source = Shuffle(mixes: mixes)
        var pool: [Track] = []
        var ids = Set<String>(), albums = Set<String>(), seen = Set<String>()
        defer { if !pool.isEmpty { DiscoverCache.save(pool, epoch: epoch) } }
        for _ in 0..<12 {
            guard !Task.isCancelled, let batch = try? await source.nextBatch(min: 60) else { break }
            for t in batch {
                guard let a = t.album, let c = a.coverUrl else { continue }
                if ids.insert(t.id).inserted, albums.insert(a.id).inserted, seen.insert(c).inserted { pool.append(t) }
            }
            guard !Task.isCancelled else { break }
            set("discover", Double(pool.count) / Double(Self.targetCovers))
            if pool.count >= 320 || (pool.count >= Self.targetCovers && batch.isEmpty) { break }
            if pool.count >= Self.targetCovers * 2 { break }
        }
    }

    /// Runs `op`, returning early if it hasn't finished within `s` seconds (it is cancelled).
    /// Cancelling the caller cancels `op` too, which an unstructured task would not inherit.
    private static func timed(_ s: Double, _ op: @escaping @MainActor () async -> Void) async {
        let work = Task { @MainActor in await op() }
        await withTaskCancellationHandler {
            await withCheckedContinuation { (c: CheckedContinuation<Void, Never>) in
                var fired = false
                let timer = Task { @MainActor in
                    try? await Task.sleep(for: .seconds(s))
                    if !fired { fired = true; work.cancel(); c.resume() }
                }
                Task { @MainActor in
                    await work.value
                    if !fired { fired = true; timer.cancel(); c.resume() }
                }
            }
        } onCancel: {
            work.cancel()
        }
    }
}
