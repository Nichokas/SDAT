import Foundation
import SwiftUI

extension Quality: CaseIterable, Identifiable {
    public static var allCases: [Quality] { [.hiFi, .cd, .aac] }
    public var id: String { key }

    var key: String {
        switch self {
        case .hiFi: "hifi"
        case .cd: "cd"
        case .aac: "aac"
        }
    }

    init?(key: String) {
        guard let q = Quality.allCases.first(where: { $0.key == key }) else { return nil }
        self = q
    }

    var label: String {
        switch self {
        case .hiFi: "Hi-Res"
        case .cd: "CD"
        case .aac: "AAC"
        }
    }

    var detail: String {
        switch self {
        case .hiFi: "Up to 24-bit/192 kHz FLAC"
        case .cd: "16-bit/44.1 kHz FLAC"
        case .aac: "Up to 320 kbps AAC"
        }
    }
}

extension VolumeNormalization: CaseIterable, Identifiable {
    public static var allCases: [VolumeNormalization] { [.off, .auto, .album, .track] }
    public var id: String { key }

    var key: String {
        switch self {
        case .off: "off"
        case .auto: "auto"
        case .album: "album"
        case .track: "track"
        }
    }

    init?(key: String) {
        guard let n = VolumeNormalization.allCases.first(where: { $0.key == key }) else { return nil }
        self = n
    }

    var label: String {
        switch self {
        case .off: "Off"
        case .auto: "Automatic"
        case .album: "Album"
        case .track: "Track"
        }
    }
}

/// User preferences (UserDefaults). Secrets never go here; see Keychain.
@Observable
final class Preferences {
    static let shared = Preferences()
    private let d = UserDefaults.standard

    var streamingQuality: Quality {
        didSet { d.set(streamingQuality.key, forKey: "streamingQuality") }
    }
    var dolbyAtmos: Bool { didSet { d.set(dolbyAtmos, forKey: "dolbyAtmos") } }
    var streamRequest: StreamRequest { StreamRequest(quality: streamingQuality, atmos: dolbyAtmos && !bitPerfect) }
    var downloadQuality: Quality {
        didSet { d.set(downloadQuality.key, forKey: "downloadQuality") }
    }
    var downloadOverCellular: Bool { didSet { d.set(downloadOverCellular, forKey: "downloadOverCellular") } }
    var preloadNext: Bool { didSet { d.set(preloadNext, forKey: "preloadNext") } }
    var autoplay: Bool { didSet { d.set(autoplay, forKey: "autoplay") } }
    var volumeNormalization: VolumeNormalization {
        didSet { d.set(volumeNormalization.key, forKey: "volumeNormalization") }
    }
    /// Unity gain and no Atmos mix, with the output at each lossless track's own sample rate.
    /// It overrides `volumeNormalization` and `dolbyAtmos` without changing them.
    var bitPerfect: Bool { didSet { d.set(bitPerfect, forKey: "bitPerfect") } }
    var normalization: VolumeNormalization { bitPerfect ? .off : volumeNormalization }
    /// Bytes the audio cache may use; 0 turns it off.
    var audioCacheLimit: UInt64 {
        didSet {
            d.set(audioCacheLimit, forKey: "audioCacheLimit")
            audioCacheSetLimit(bytes: audioCacheLimit)
        }
    }
    /// The order picked for each list of the collection, `nil` for its own.
    var trackSort: TrackOrder? { didSet { d.set(trackSort?.key, forKey: "trackSort") } }
    var albumSort: AlbumOrder? { didSet { d.set(albumSort?.key, forKey: "albumSort") } }
    var artistSort: ArtistOrder? { didSet { d.set(artistSort?.key, forKey: "artistSort") } }
    var playlistSort: PlaylistOrder? { didSet { d.set(playlistSort?.key, forKey: "playlistSort") } }
    var scrobbleLastFm: Bool { didSet { d.set(scrobbleLastFm, forKey: "scrobbleLastFm") } }
    var scrobbleListenBrainz: Bool { didSet { d.set(scrobbleListenBrainz, forKey: "scrobbleListenBrainz") } }
    var statsFromLastFm: Bool { didSet { d.set(statsFromLastFm, forKey: "statsFromLastFm") } }

    /// This install's identity as a TIDAL player (Handoff), created once.
    var handoffKey: String {
        if let k = d.string(forKey: "handoffInstallationKey") { return k }
        let k = handoffNewInstallationKey()
        d.set(k, forKey: "handoffInstallationKey")
        return k
    }

    private init() {
        streamingQuality = Quality(key: d.string(forKey: "streamingQuality") ?? "") ?? .hiFi
        dolbyAtmos = d.bool(forKey: "dolbyAtmos")
        downloadQuality = Quality(key: d.string(forKey: "downloadQuality") ?? "") ?? .hiFi
        downloadOverCellular = d.bool(forKey: "downloadOverCellular")
        preloadNext = d.object(forKey: "preloadNext") as? Bool ?? true
        autoplay = d.object(forKey: "autoplay") as? Bool ?? true
        volumeNormalization = VolumeNormalization(key: d.string(forKey: "volumeNormalization") ?? "") ?? .auto
        bitPerfect = d.bool(forKey: "bitPerfect")
        audioCacheLimit = (d.object(forKey: "audioCacheLimit") as? NSNumber)?.uint64Value ?? audioCacheLimitDefault()
        trackSort = TrackOrder(key: d.string(forKey: "trackSort"))
        albumSort = AlbumOrder(key: d.string(forKey: "albumSort"))
        artistSort = ArtistOrder(key: d.string(forKey: "artistSort"))
        playlistSort = PlaylistOrder(key: d.string(forKey: "playlistSort"))
        scrobbleLastFm = d.bool(forKey: "scrobbleLastFm")
        scrobbleListenBrainz = d.bool(forKey: "scrobbleListenBrainz")
        statsFromLastFm = d.bool(forKey: "statsFromLastFm")
    }

    func reset() {
        streamingQuality = .hiFi
        dolbyAtmos = false
        downloadQuality = .hiFi
        downloadOverCellular = false
        preloadNext = true
        autoplay = true
        volumeNormalization = .auto
        bitPerfect = false
        audioCacheLimit = audioCacheLimitDefault()
        trackSort = nil
        albumSort = nil
        artistSort = nil
        playlistSort = nil
        scrobbleLastFm = false
        scrobbleListenBrainz = false
        statsFromLastFm = false
    }
}

/// tonearm-core reads its config through this callback.
final class DefaultsAppConfig: AppConfig, @unchecked Sendable {
    func streamingQuality() -> Quality {
        Quality(key: UserDefaults.standard.string(forKey: "streamingQuality") ?? "") ?? .hiFi
    }

    func configDir() -> String? {
        FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first?.path
    }
}

/// What a stream actually delivers (the user's quality setting is a maximum), read from its formats.
enum Delivery: Equatable {
    case atmos
    case stereo(Quality)

    /// `quality` stands in only when the formats are unknown (old downloads); for an Atmos mix it means nothing.
    init(formats: [String], quality: Quality) {
        self = if formats.contains("EAC3_JOC") { .atmos }
            else if formats.contains("FLAC_HIRES") { .stereo(.hiFi) }
            else if formats.contains("FLAC") { .stereo(.cd) }
            else if formats.isEmpty { .stereo(quality) }
            else { .stereo(.aac) }
    }

    var lossless: Bool { self == .stereo(.hiFi) || self == .stereo(.cd) }

    /// Readable badge text (TIDAL's delivered formats: CD is always 16/44.1, AAC high is 320 kbps).
    var badgeText: String {
        switch self {
        case .atmos: "Dolby Atmos"
        case .stereo(.hiFi): "Hi-Res Lossless"
        case .stereo(.cd): "CD Quality"
        case .stereo(.aac): "AAC"
        }
    }
}

extension Stream {
    var delivery: Delivery { Delivery(formats: formats, quality: quality) }
}

extension CachedTrack {
    var delivery: Delivery { Delivery(formats: formats, quality: quality) }
}
