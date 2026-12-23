import Foundation
import AVFoundation
import UIKit

/// Offline tracks. TIDAL only hands out HLS playlists, so a download fetches the
/// (fMP4) media playlist's init segment + fragments and concatenates them into one
/// fragmented MP4 that AVPlayer plays from disk. Encrypted (EXT-X-KEY) or MPEG-TS
/// streams are refused with a clear error.
/// Files live in Application Support/Downloads, excluded from iCloud backup;
/// `index.json` holds metadata, artwork path, quality and size.
@MainActor @Observable
final class Downloads {
    static let shared = Downloads()

    struct Entry: Codable {
        var track: DiscoverCache.T
        var file: String
        var cover: String?
        var quality: String
        var size: Int64
        var date: Date
        var gainDb, peak, albumGainDb, albumPeak: Double?
        // Added later; optional so older index.json files still decode.
        var formats: [String]?
        var codec: String?        // HLS CODECS, e.g. "flac", "mp4a.40.2"
        var bandwidth: Int?       // bits/s from EXT-X-STREAM-INF
        var sampleRate: Int?      // Hz, from the init segment
        var bitDepth: Int?        // FLAC only, from the init segment
        // Album metadata for the offline album page (optional: absent in old entries).
        var albumArtist: String?
        var albumYear: String?
        var trackNumber: Int?

        /// "HI-RES 24-bit/96 kHz", "FLAC 16-bit/44.1 kHz", "AAC 320 kbps"; nil when unknown (old entries).
        var qualityText: String? {
            let khz = sampleRate.map { r -> String in
                let k = Double(r) / 1000
                return k == k.rounded() ? "\(Int(k)) kHz" : String(format: "%.1f kHz", k)
            }
            let isFlac = codec?.lowercased().contains("flac") == true || formats?.contains(where: { $0.hasPrefix("FLAC") }) == true
            if isFlac {
                let hires = (bitDepth ?? 16) > 16 || (sampleRate ?? 44100) > 48000
                let spec = [bitDepth.map { "\($0)-bit" }, khz].compactMap { $0 }.joined(separator: "/")
                let head = hires ? "HI-RES FLAC" : "FLAC"
                return spec.isEmpty ? head : "\(head) \(spec)"
            }
            if codec != nil || formats?.isEmpty == false {
                let kb = bandwidth.map { " \($0 / 1000) kbps" } ?? ""
                return "AAC" + kb + (khz.map { " · \($0)" } ?? "")
            }
            return nil
        }
    }
    enum State: Equatable { case none, queued, downloading(Double), done, failed(String) }

    private(set) var entries: [String: Entry] = [:]
    private(set) var progress: [String: Double] = [:]
    private(set) var failures: [String: String] = [:]
    @ObservationIgnored private var pending: [Track] = []
    @ObservationIgnored private var worker: Task<Void, Never>?
    @ObservationIgnored private var removal: Task<Void, Never>?
    private var currentID: String?
    /// Remote cover URL → local file, so covers show offline.
    @ObservationIgnored private var coverMap: [String: URL] = [:]
    @ObservationIgnored private var albumMeta: [String: AlbumDetail] = [:]

    nonisolated static var dir: URL {
        let d = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Downloads", isDirectory: true)
        if !FileManager.default.fileExists(atPath: d.path) {
            try? FileManager.default.createDirectory(at: d, withIntermediateDirectories: true)
            var u = d; var v = URLResourceValues(); v.isExcludedFromBackup = true
            try? u.setResourceValues(v)
        }
        return d
    }
    nonisolated private static var indexURL: URL { dir.appendingPathComponent("index.json") }

    private init() {
        if let d = try? Data(contentsOf: Self.indexURL),
           let e = try? JSONDecoder().decode([String: Entry].self, from: d) {
            // Drop entries whose file vanished.
            entries = e.filter { FileManager.default.fileExists(atPath: Self.dir.appendingPathComponent($0.value.file).path) }
        }
        rebuildCoverMap()
        Task { try? await Task.sleep(for: .seconds(8)); await backfillCovers() }
    }

    /// Downloaded tracks of an album, in album order when known.
    func tracks(inAlbum albumId: String) -> [Track] {
        entries.values.filter { $0.track.albumId == albumId }
            .sorted { ($0.trackNumber ?? Int.max, $0.date) < ($1.trackNumber ?? Int.max, $1.date) }
            .compactMap { DiscoverCache.decode([$0.track]).first }
    }
    func albumInfo(_ albumId: String) -> (artist: String?, year: String?) {
        let e = entries.values.first { $0.track.albumId == albumId }
        return (e?.albumArtist, e?.albumYear)
    }
    /// Online album page loaded: fill album metadata into entries of that album.
    func note(_ d: AlbumDetail) {
        var changed = false
        for (i, t) in d.tracks.enumerated() where entries[t.id] != nil {
            entries[t.id]!.albumArtist = d.album.artistLine
            entries[t.id]!.albumYear = d.album.releaseDate.map { String($0.prefix(4)) }
            entries[t.id]!.trackNumber = i + 1
            changed = true
        }
        if changed { saveIndex() }
    }

    /// Saves artwork for entries without it: memory cache first, then the network (low priority).
    func backfillCovers() async {
        guard removal == nil else { return }
        for (id, e) in entries where e.cover == nil {
            guard removal == nil, entries[id] != nil else { continue }
            guard let t = DiscoverCache.decode([e.track]).first, let a = t.album,
                  let remote = a.coverUrlLarge ?? a.coverUrl else { continue }
            let cname = "cover-\(a.id).jpg"
            let cf = Self.dir.appendingPathComponent(cname)
            if !FileManager.default.fileExists(atPath: cf.path) {
                var data = [remote, a.coverUrl].compactMap { $0 }.lazy.compactMap { ImageStore.shared.cached($0)?.jpegData(compressionQuality: 0.9) }.first
                if data == nil, let u = URL(string: remote) { data = try? await URLSession.shared.data(from: u).0 }
                guard removal == nil, entries[id] != nil, let data, UIImage(data: data) != nil else { continue }
                try? data.write(to: cf, options: .atomic)
            }
            entries[id]?.cover = cname
        }
        if removal == nil, !entries.isEmpty { saveIndex() }
    }

    // MARK: queries

    func state(_ id: String) -> State {
        if entries[id] != nil { return .done }
        if let p = progress[id] { return currentID == id ? .downloading(p) : .queued }
        if let f = failures[id] { return .failed(f) }
        return .none
    }
    func isDownloaded(_ id: String) -> Bool { entries[id] != nil }
    func localURL(_ id: String) -> URL? { entries[id].map { Self.dir.appendingPathComponent($0.file) } }
    func localCover(_ id: String) -> URL? { entries[id]?.cover.map { Self.dir.appendingPathComponent($0) } }
    func coverFile(forRemote url: String) -> URL? { coverMap[url] }
    var totalSize: Int64 { entries.values.reduce(0) { $0 + $1.size } }
    var tracks: [Track] {
        entries.values.sorted { $0.date > $1.date }.compactMap { DiscoverCache.decode([$0.track]).first }
    }
    /// Queued or downloading, in order.
    var inProgress: [Track] { activeOrder.compactMap { progress[$0] != nil ? activeTracks[$0] : nil } }
    @ObservationIgnored private var activeTracks: [String: Track] = [:]
    private(set) var activeOrder: [String] = [] { didSet { if activeOrder.isEmpty { batchTotal = 0 } } }
    /// Tracks added since the queue was last empty (cancelled ones are taken out).
    private(set) var batchTotal = 0
    var isActive: Bool { !activeOrder.isEmpty }
    /// Finished items of the current batch, and the track being fetched (system progress UI).
    var batchDone: Int { max(0, batchTotal - activeOrder.count) }
    var batchCount: Int { batchTotal }
    var currentTitle: String? { currentID.flatMap { activeTracks[$0] }.map { "\($0.displayTitle) · \($0.artistLine)" } }

    // MARK: pending queue on disk (resumed when the app opens again)

    nonisolated private static var pendingURL: URL { dir.appendingPathComponent("pending.json") }
    /// Set while the background task expired: the on-disk queue must survive the teardown.
    @ObservationIgnored private var frozen = false
    private func savePending() {
        guard !frozen, removal == nil else { return }
        let list = DiscoverCache.encode(activeOrder.compactMap { activeTracks[$0] })
        if list.isEmpty { try? FileManager.default.removeItem(at: Self.pendingURL) }
        else { try? JSONEncoder().encode(list).write(to: Self.pendingURL, options: .atomic) }
    }
    /// Background time ran out: stop the worker but keep the queue (not failed) for next launch.
    func suspend() {
        guard removal == nil else { return }
        savePending()
        frozen = true
        pending = []; progress = [:]; activeOrder = []; activeTracks = [:]
        currentID = nil
        worker?.cancel()
    }
    /// Re-queues downloads interrupted by expiry, a kill or a crash.
    func resumePending() {
        guard removal == nil else { return }
        frozen = false
        guard let d = try? Data(contentsOf: Self.pendingURL),
              let list = try? JSONDecoder().decode([DiscoverCache.T].self, from: d) else { return }
        let tracks = DiscoverCache.decode(list)
        if !tracks.isEmpty { download(tracks) }
    }
    /// Whole-batch progress: finished tracks plus the in-flight fraction, over the batch.
    var batchProgress: Double {
        guard batchTotal > 0 else { return 0 }
        let cur = currentID.flatMap { progress[$0] } ?? 0
        return min(1, (Double(batchTotal - activeOrder.count) + cur) / Double(batchTotal))
    }
    func entry(_ id: String) -> Entry? { entries[id] }

    /// Stream record for a downloaded file, so Player can treat it like a remote stream.
    func localStream(_ id: String) -> Stream? {
        guard let e = entries[id], let u = localURL(id),
              let size = try? u.resourceValues(forKeys: [.fileSizeKey]).fileSize, size > 0 else { return nil }
        let q = Quality(key: e.quality) ?? .hiFi
        return Stream(url: u.absoluteString, quality: q, formats: e.formats ?? [],
                      trackGain: e.gainDb.map { Gain(gainDb: $0, peak: e.peak ?? 1) },
                      albumGain: e.albumGainDb.map { Gain(gainDb: $0, peak: e.albumPeak ?? 1) })
    }

    // MARK: actions

    /// Queues tracks; already downloaded / queued / unstreamable ones are skipped.
    func download(_ list: [Track]) {
        guard removal == nil else { return }
        var added = 0
        for t in list where t.streamable && entries[t.id] == nil && progress[t.id] == nil {
            failures[t.id] = nil
            progress[t.id] = 0
            pending.append(t)
            activeTracks[t.id] = t; activeOrder.append(t.id); batchTotal += 1
            added += 1
        }
        if added > 0 { savePending(); pump(); BackgroundDownloads.shared.begin() }
    }

    func cancel(_ id: String) {
        pending.removeAll { $0.id == id }
        if progress[id] != nil, batchTotal > 0 { batchTotal -= 1 }
        progress[id] = nil
        activeOrder.removeAll { $0 == id }; activeTracks[id] = nil
        if currentID == id {
            currentID = nil
            worker?.cancel()
        }
        savePending()
    }
    func cancelAll() { for id in Array(progress.keys) { cancel(id) } }

    func remove(_ id: String) {
        cancel(id)
        failures[id] = nil
        guard let e = entries.removeValue(forKey: id) else { return }
        try? FileManager.default.removeItem(at: Self.dir.appendingPathComponent(e.file))
        if let c = e.cover, !entries.values.contains(where: { $0.cover == c }) {
            try? FileManager.default.removeItem(at: Self.dir.appendingPathComponent(c))
        }
        saveIndex()
    }
    func remove(_ list: [Track]) { for t in list { remove(t.id) } }

    /// Cancels queued / in-flight downloads, waits for the worker to stop, then deletes
    /// every file (tracks, covers, index). Nothing can be recreated afterwards.
    func removeAll() async {
        if let removal { await removal.value; return }
        let task = Task {
            defer { removal = nil }
            await deleteDownloads()
        }
        removal = task
        await task.value
    }

    private func deleteDownloads() async {
        pending = []
        progress = [:]; activeOrder = []; activeTracks = [:]
        currentID = nil
        if let worker { worker.cancel(); await worker.value }
        failures = [:]; entries = [:]; coverMap = [:]
        await indexWrite?.value; indexWrite = nil
        let d = Self.dir
        await Task.detached(priority: .userInitiated) { try? FileManager.default.removeItem(at: d) }.value
    }

    // MARK: worker

    private func pump() {
        guard removal == nil, worker == nil, !pending.isEmpty else { return }
        worker = Task { [weak self] in
            while let self, let t = self.pending.first {
                self.pending.removeFirst()
                self.currentID = t.id
                self.progress[t.id] = 0
                let bg = BackgroundAssertion(name: "download")
                do {
                    defer { bg.end() }
                    let e = try await self.fetch(t)
                    if !Task.isCancelled {
                        self.entries[t.id] = e
                        self.saveIndex()
                    } else { try? FileManager.default.removeItem(at: Self.dir.appendingPathComponent(e.file)) }
                } catch is CancellationError {
                } catch {
                    if !Task.isCancelled { self.failures[t.id] = friendlyMessage(error) }
                }
                if Task.isCancelled { self.worker = nil; self.pump(); return }
                self.progress[t.id] = nil
                self.activeOrder.removeAll { $0 == t.id }; self.activeTracks[t.id] = nil
                self.currentID = nil
                self.savePending()
            }
            self?.worker = nil
        }
    }

    enum Failure: LocalizedError {
        case encrypted, unsupported(String), unplayable
        var errorDescription: String? {
            switch self {
            case .encrypted: "This track's stream is encrypted (DRM) and can't be saved."
            case .unsupported(let w): "Unsupported stream format (\(w))."
            case .unplayable: "The downloaded file isn't playable."
            }
        }
    }

    @ObservationIgnored private lazy var wifiSession: URLSession = Self.makeSession(cellular: false)
    @ObservationIgnored private lazy var cellularSession: URLSession = Self.makeSession(cellular: true)

    private static func makeSession(cellular: Bool) -> URLSession {
        let c = URLSessionConfiguration.default
        c.allowsCellularAccess = cellular
        c.waitsForConnectivity = false
        c.timeoutIntervalForRequest = 30
        c.httpMaximumConnectionsPerHost = 6
        return URLSession(configuration: c)
    }

    private func session() -> URLSession {
        Preferences.shared.downloadOverCellular ? cellularSession : wifiSession
    }

    private func fetch(_ t: Track) async throws -> Entry {
        let net = session()
        // Always the top tier (core asks TIDAL for FLAC_HIRES,FLAC,AACLC,HEAACV1 and it
        // returns the best the account/track allows), independent of the streaming setting.
        let s = try await SDAT.stream(trackId: t.id, request: StreamRequest(quality: .hiFi, atmos: false))
        var (text, base) = try await Self.playlist(s.url, net)
        var variant: Variant?
        if text.contains("#EXT-X-STREAM-INF") {
            guard let v = Self.bestVariant(text, base: base) else { throw Failure.unsupported("master playlist") }
            variant = v
            (text, base) = try await Self.playlist(v.url.absoluteString, net)
        }
        let media = try Self.parse(text, base: base)
        var sampleRate: Int?, bitDepth: Int?

        let name = "\(t.id).mp4"
        // Keep the .mp4 extension: AVURLAsset infers the container from it, so a ".part"
        // suffix made every finished download fail the playability check.
        let tmp = Self.dir.appendingPathComponent("\(t.id).part.mp4")
        let dst = Self.dir.appendingPathComponent(name)
        try? FileManager.default.removeItem(at: tmp)
        FileManager.default.createFile(atPath: tmp.path, contents: nil)
        let h = try FileHandle(forWritingTo: tmp)
        do {
            let parts = [media.map] + media.segments
            for (i, u) in parts.enumerated() {
                try Task.checkCancellation()
                guard progress[t.id] != nil else { throw CancellationError() }
                let (d, _) = try await Self.get(u, net)
                try Task.checkCancellation()
                if i == 0 { (sampleRate, bitDepth) = Self.audioSpec(init: d) }
                try h.write(contentsOf: d)
                progress[t.id] = Double(i + 1) / Double(parts.count)
            }
            try h.close()
        } catch {
            try? h.close(); try? FileManager.default.removeItem(at: tmp); throw error
        }
        guard (try? await AVURLAsset(url: tmp).load(.isPlayable)) == true else {
            try? FileManager.default.removeItem(at: tmp); throw Failure.unplayable
        }
        if Task.isCancelled || progress[t.id] == nil { try? FileManager.default.removeItem(at: tmp); throw CancellationError() }
        try? FileManager.default.removeItem(at: dst)
        try FileManager.default.moveItem(at: tmp, to: dst)
        let size = (try? dst.resourceValues(forKeys: [.fileSizeKey]).fileSize).map(Int64.init) ?? 0

        var cover: String?
        if let a = t.album, let cu = URL(string: a.coverUrlLarge ?? a.coverUrl ?? "") {
            let cname = "cover-\(a.id).jpg"
            let cf = Self.dir.appendingPathComponent(cname)
            if FileManager.default.fileExists(atPath: cf.path) { cover = cname }
            else if let d = try? await Self.get(cu, net).0, !Task.isCancelled { try? d.write(to: cf, options: .atomic); cover = cname }
        }
        if let a = t.album, let cover {
            for r in [a.coverUrl, a.coverUrlLarge].compactMap({ $0 }) { coverMap[r] = Self.dir.appendingPathComponent(cover) }
        }
        var meta: (String?, String?, Int?) = (nil, nil, nil)
        if let a = t.album {
            if albumMeta[a.id] == nil, let d = try? await SDAT.album(id: a.id) { albumMeta[a.id] = d }
            if let d = albumMeta[a.id] {
                meta = (d.album.artistLine, d.album.releaseDate.map { String($0.prefix(4)) },
                        d.tracks.firstIndex { $0.id == t.id }.map { $0 + 1 })
            }
        }
        return Entry(track: DiscoverCache.encode([t])[0], file: name, cover: cover, quality: s.quality.key,
                     size: size, date: Date(), gainDb: s.trackGain?.gainDb, peak: s.trackGain?.peak,
                     albumGainDb: s.albumGain?.gainDb, albumPeak: s.albumGain?.peak,
                     formats: s.formats, codec: variant?.codecs, bandwidth: variant?.bandwidth,
                     sampleRate: sampleRate, bitDepth: bitDepth,
                     albumArtist: meta.0, albumYear: meta.1, trackNumber: meta.2)
    }

    struct Variant { var url: URL; var bandwidth: Int?; var codecs: String? }

    /// Best variant of a master playlist: lossless codec first, then highest BANDWIDTH.
    nonisolated static func bestVariant(_ text: String, base: URL?) -> Variant? {
        let lines = text.split(whereSeparator: \.isNewline).map { $0.trimmingCharacters(in: .whitespaces) }
        var out: [Variant] = []
        for (i, l) in lines.enumerated() where l.hasPrefix("#EXT-X-STREAM-INF:") {
            guard let uri = lines.dropFirst(i + 1).first(where: { !$0.isEmpty && !$0.hasPrefix("#") }),
                  let u = URL(string: uri, relativeTo: base)?.absoluteURL else { continue }
            func attr(_ k: String) -> String? {
                guard let r = l.range(of: "[:,]\(k)=(\"[^\"]*\"|[^,]*)", options: .regularExpression) else { return nil }
                return String(l[r].drop(while: { $0 != "=" }).dropFirst()).trimmingCharacters(in: CharacterSet(charactersIn: "\""))
            }
            out.append(Variant(url: u, bandwidth: attr("BANDWIDTH").flatMap { Int($0) }, codecs: attr("CODECS")))
        }
        func lossless(_ v: Variant) -> Bool { v.codecs?.lowercased().contains("flac") == true || v.codecs?.lowercased().contains("alac") == true }
        return out.max { a, b in
            if lossless(a) != lossless(b) { return !lossless(a) }
            return (a.bandwidth ?? 0) < (b.bandwidth ?? 0)
        }
    }

    /// Sample rate and (FLAC) bit depth from an fMP4 init segment: the `dfLa` STREAMINFO
    /// block, else the `mp4a` sample entry's rate.
    nonisolated static func audioSpec(init d: Data) -> (Int?, Int?) {
        let b = [UInt8](d)
        func find(_ tag: String) -> Int? {
            let t = Array(tag.utf8)
            guard b.count >= 7 else { return nil }
            for i in 4..<(b.count - 3) where b[i] == t[0] && b[i+1] == t[1] && b[i+2] == t[2] && b[i+3] == t[3] { return i }
            return nil
        }
        // dfLa: tag(4) version/flags(4) blockHeader(4) STREAMINFO: block sizes(4) frame sizes(6) then 20b rate, 3b ch, 5b bps
        if let i = find("dfLa"), i + 4 + 4 + 4 + 10 + 4 <= b.count {
            let p = i + 4 + 4 + 4 + 10
            let rate = Int(b[p]) << 12 | Int(b[p+1]) << 4 | Int(b[p+2]) >> 4
            let bps = ((Int(b[p+2]) & 1) << 4 | Int(b[p+3]) >> 4) + 1
            return (rate > 0 ? rate : nil, bps)
        }
        // AudioSampleEntry: tag(4) reserved(6) dataRef(2) reserved(8) ch(2) size(2) pre(2) res(2) rate 16.16
        if let i = find("mp4a"), i + 4 + 28 + 2 <= b.count {
            let p = i + 4 + 24
            let rate = Int(b[p]) << 8 | Int(b[p+1])
            return (rate > 0 ? rate : nil, nil)
        }
        return (nil, nil)
    }

    /// The best variant's media playlist when `url` is an HLS master playlist, else nil. One quick
    /// try: playback falls back to `url` rather than wait.
    static func bestVariantURL(of url: String) async -> URL? {
        guard let (text, base) = await quickPlaylist(url), text.contains("#EXT-X-STREAM-INF") else { return nil }
        return bestVariant(text, base: base)?.url
    }

    /// The init segment of the URL AVPlayer will open. An adaptive master has no single sample rate.
    static func sampleRate(of url: String) async -> Int? {
        if let u = URL(string: url), u.isFileURL {
            guard let h = try? FileHandle(forReadingFrom: u) else { return nil }
            defer { try? h.close() }
            return (try? h.read(upToCount: 64 << 10)).flatMap { audioSpec(init: $0).0 }
        }
        return await withTaskGroup(of: Int?.self) { group in
            group.addTask { await streamSampleRate(url) }
            group.addTask {
                try? await Task.sleep(for: .seconds(5))
                return nil
            }
            let rate = await group.next() ?? nil
            group.cancelAll()
            return rate
        }
    }

    private static func streamSampleRate(_ url: String) async -> Int? {
        guard let (text, base) = await quickPlaylist(url), !text.contains("#EXT-X-STREAM-INF:"),
              let request = initialMapRequest(text, base: base),
              let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse else { return nil }
        if let range = request.value(forHTTPHeaderField: "Range") {
            let firstByte = range.dropFirst("bytes=".count).prefix(while: { $0 != "-" })
            if http.statusCode == 206 {
                guard http.value(forHTTPHeaderField: "Content-Range")?.hasPrefix("bytes \(firstByte)-") == true else { return nil }
            } else {
                guard http.statusCode == 200, firstByte == "0" else { return nil }
            }
        } else {
            guard http.statusCode == 200 else { return nil }
        }
        return audioSpec(init: data.prefix(64 << 10)).0
    }

    private static func initialMapRequest(_ text: String, base: URL?) -> URLRequest? {
        for raw in text.split(whereSeparator: \.isNewline) {
            let line = raw.trimmingCharacters(in: .whitespaces)
            if line.isEmpty { continue }
            guard line.hasPrefix("#") else { return nil }
            guard line.hasPrefix("#EXT-X-MAP:") else { continue }
            guard let url = mapURL(line, base: base) else { return nil }
            var request = URLRequest(url: url)
            if let attribute = line.range(of: #"[:,]BYTERANGE="[^"]*""#, options: .regularExpression) {
                let range = line[attribute].dropFirst(",BYTERANGE=\"".count).dropLast().split(separator: "@", omittingEmptySubsequences: false)
                guard range.count == 2, let length = Int(range[0]), length > 0,
                      let offset = Int(range[1]), offset >= 0 else { return nil }
                let (last, overflow) = offset.addingReportingOverflow(min(length, 64 << 10) - 1)
                guard !overflow else { return nil }
                request.setValue("bytes=\(offset)-\(last)", forHTTPHeaderField: "Range")
            }
            return request
        }
        return nil
    }

    private static func mapURL(_ line: String, base: URL?) -> URL? {
        guard let r = line.range(of: #"URI="([^"]+)""#, options: .regularExpression) else { return nil }
        return URL(string: String(line[r].dropFirst(5).dropLast()), relativeTo: base)?.absoluteURL
    }

    private static func quickPlaylist(_ url: String) async -> (String, URL?)? {
        if url.hasPrefix("data:") { return try? await playlist(url, .shared) }
        guard let u = URL(string: url), !u.isFileURL,
              let (d, r) = try? await URLSession.shared.data(for: URLRequest(url: u, timeoutInterval: 5)),
              (r as? HTTPURLResponse).map({ (200..<300).contains($0.statusCode) }) ?? false,
              let text = String(data: d, encoding: .utf8) else { return nil }
        // Relative variant paths are relative to where a redirect led.
        return (text, r.url ?? u)
    }

    /// Downloads with 3 attempts (backoff 1 s, 2 s).
    private static func get(_ u: URL, _ net: URLSession) async throws -> (Data, URL) {
        var last: Error = URLError(.unknown)
        for attempt in 0..<3 {
            try Task.checkCancellation()
            do {
                let (d, r) = try await net.data(from: u)
                if let h = r as? HTTPURLResponse, !(200..<300).contains(h.statusCode) { throw URLError(.badServerResponse) }
                return (d, r.url ?? u)
            } catch let e as URLError where e.code == .cancelled { throw CancellationError() }
            catch { last = error; try await Task.sleep(for: .seconds(attempt + 1)) }
        }
        throw last
    }

    private static func playlist(_ s: String, _ net: URLSession) async throws -> (String, URL?) {
        if s.hasPrefix("data:"), let comma = s.firstIndex(of: ",") {
            let meta = s[..<comma], body = String(s[s.index(after: comma)...])
            let data = meta.hasSuffix(";base64") ? Data(base64Encoded: body) : body.removingPercentEncoding?.data(using: .utf8)
            guard let data, let text = String(data: data, encoding: .utf8) else { throw Failure.unsupported("manifest") }
            return (text, nil)
        }
        guard let u = URL(string: s) else { throw Failure.unsupported("manifest URL") }
        let (d, base) = try await get(u, net)
        guard let text = String(data: d, encoding: .utf8) else { throw Failure.unsupported("manifest") }
        return (text, base)
    }

    private static func parse(_ text: String, base: URL?) throws -> (map: URL, segments: [URL]) {
        var map: URL?, segs: [URL] = []
        for raw in text.split(whereSeparator: \.isNewline) {
            let l = raw.trimmingCharacters(in: .whitespaces)
            if l.hasPrefix("#EXT-X-KEY") || l.hasPrefix("#EXT-X-SESSION-KEY") {
                if !l.contains("METHOD=NONE") { throw Failure.encrypted }
            } else if l.hasPrefix("#EXT-X-BYTERANGE") || (l.hasPrefix("#EXT-X-MAP") && l.contains("BYTERANGE")) {
                throw Failure.unsupported("byte ranges")
            } else if l.hasPrefix("#EXT-X-MAP") {
                guard let nextMap = mapURL(l, base: base) else { throw Failure.unsupported("initialization URL") }
                if let map, map != nextMap, !segs.isEmpty { throw Failure.unsupported("multiple initialization segments") }
                map = nextMap
            } else if !l.isEmpty, !l.hasPrefix("#") {
                guard map != nil else { throw Failure.unsupported("MPEG-TS") }
                guard let u = URL(string: l, relativeTo: base)?.absoluteURL else { throw Failure.unsupported("segment URL") }
                segs.append(u)
            }
        }
        guard let map else { throw Failure.unsupported(segs.isEmpty ? "empty playlist" : "MPEG-TS") }
        guard !segs.isEmpty else { throw Failure.unsupported("empty playlist") }
        return (map, segs)
    }

    // MARK: index

    private func saveIndex() {
        rebuildCoverMap()
        let snapshot = entries
        let prev = indexWrite
        // Chained so writes land in call order; the last snapshot always wins.
        indexWrite = Task.detached(priority: .utility) {
            await prev?.value
            try? JSONEncoder().encode(snapshot).write(to: Downloads.indexURL, options: .atomic)  // fails if the folder was wiped
        }
    }
    @ObservationIgnored private var indexWrite: Task<Void, Never>?
    private func rebuildCoverMap() {
        coverMap = [:]
        for e in entries.values {
            guard let c = e.cover else { continue }
            for r in [e.track.cover, e.track.coverLarge].compactMap({ $0 }) { coverMap[r] = Self.dir.appendingPathComponent(c) }
        }
    }
}

@MainActor
private final class BackgroundAssertion {
    private var id: UIBackgroundTaskIdentifier = .invalid

    init(name: String) {
        id = UIApplication.shared.beginBackgroundTask(withName: name) { [weak self] in
            MainActor.assumeIsolated { self?.end() }
        }
    }

    func end() {
        guard id != .invalid else { return }
        let current = id
        id = .invalid
        UIApplication.shared.endBackgroundTask(current)
    }
}
