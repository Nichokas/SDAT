import SwiftUI
import UniformTypeIdentifiers

/// Copies a public Spotify playlist into a new TIDAL playlist.
struct SpotifyImportSheet: View {
    @Environment(\.dismiss) private var dismiss
    @State private var importer = SpotifyImporter.shared
    @State private var link = ""

    var body: some View {
        NavigationStack {
            List {
                switch importer.state {
                case .running(let kind, let progress): RunningSection(kind: kind, progress: progress, sheet: .playlist)
                case .done(.playlist(let report)): summary(report)
                case .failed(.playlist, let message): form(error: message)
                default: form(error: nil)
                }
            }
            .navigationTitle("Import from Spotify")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("Close") { dismiss() } }
        }
        .presentationDetents([.medium, .large])
    }

    @ViewBuilder
    private func form(error: String?) -> some View {
        Section {
            TextField("Spotify playlist link", text: $link)
                .keyboardType(.URL)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .submitLabel(.go)
                .onSubmit(start)
            Button("Import", action: start).disabled(!isSpotifyPlaylistLink(link: link))
            if let error { ErrorBanner(text: error) }
        } footer: {
            Text("The playlist must be public. In Spotify, use Share, then Copy link to playlist. SDAT creates a TIDAL playlist with the tracks TIDAL has.")
        }
    }

    @ViewBuilder
    private func summary(_ report: ImportReport) -> some View {
        Section {
            LabeledContent(report.name, value: "\(report.imported.formatted()) tracks")
            Button("Open playlist") {
                dismiss()
                importer.reset()
                Chrome.shared.push(.playlist(report.playlistId))
            }
            Button("Import another") { link = ""; importer.reset() }
        } footer: {
            if report.skipped > 0 {
                Text("\(report.skipped.formatted()) entries were skipped: local files, podcast episodes or tracks Spotify no longer has.")
            }
        }
        MissingSection(missing: report.missing)
    }

    private func start() {
        if isSpotifyPlaylistLink(link: link) { importer.startPlaylist(link: link) }
    }
}

/// Adds the Liked Songs in the `YourLibrary.json` of a Spotify data export to the favourite tracks.
struct LikedSongsImportSheet: View {
    @Environment(\.dismiss) private var dismiss
    @State private var importer = SpotifyImporter.shared
    @State private var choosing = false
    @State private var readError: String?

    var body: some View {
        NavigationStack {
            List {
                switch importer.state {
                case .running(let kind, let progress): RunningSection(kind: kind, progress: progress, sheet: .likedSongs)
                case .done(.likedSongs(let report)): summary(report)
                case .failed(.likedSongs, let message): form(error: readError ?? message)
                default: form(error: readError)
                }
            }
            .navigationTitle("Import Liked Songs")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("Close") { dismiss() } }
        }
        .presentationDetents([.medium, .large])
        .fileImporter(isPresented: $choosing, allowedContentTypes: [.json]) { result in
            guard case .success(let url) = result else { return }
            Task {
                let data = await Task.detached {
                    let scoped = url.startAccessingSecurityScopedResource()
                    defer { if scoped { url.stopAccessingSecurityScopedResource() } }
                    return try? Data(contentsOf: url)
                }.value
                readError = data == nil ? "SDAT can't read this file." : nil
                if let data { importer.startLikedSongs(library: data) }
            }
        }
    }

    @ViewBuilder
    private func form(error: String?) -> some View {
        Section("Get the file from Spotify") {
            step("1. Ask for your account data", "spotify.com › Account › Privacy")
            step("2. Wait for Spotify's email", "It can take a few days")
            step("3. Unzip what Spotify sends", "Inside is YourLibrary.json")
            Link("Open Spotify privacy settings", destination: URL(string: "https://www.spotify.com/account/privacy/")!)
        }
        Section {
            Button("Choose YourLibrary.json") { choosing = true }
            if let error { ErrorBanner(text: error) }
        } footer: {
            Text("SDAT adds the songs TIDAL has to your favourite tracks. Songs already in My Collection stay as they are.")
        }
    }

    private func step(_ title: String, _ detail: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title)
            Text(detail).font(.subheadline).foregroundStyle(.secondary)
        }
    }

    @ViewBuilder
    private func summary(_ report: LikedSongsReport) -> some View {
        Section {
            LabeledContent("Added to your tracks", value: report.added.formatted())
            LabeledContent("Already in My Collection", value: report.already.formatted())
            Button("Open Tracks") {
                dismiss()
                importer.reset()
                Chrome.shared.push(.collectionTracks)
            }
            Button("Import another file") { importer.reset() }
        } footer: {
            if report.skipped > 0 {
                Text("\(report.skipped.formatted()) entries were skipped: local files or tracks Spotify no longer has.")
            }
        }
        MissingSection(missing: report.missing)
    }
}

/// The running import, which may be of the other kind: one runs at a time.
private struct RunningSection: View {
    let kind: SpotifyImporter.Kind
    let progress: ImportProgress?
    let sheet: SpotifyImporter.Kind

    var body: some View {
        Section {
            if kind != sheet { Text(kind.importingTitle) }
            HStack {
                Text(progressLabel(progress, kind: kind))
                Spacer()
                ProgressView()
            }
            Button("Cancel", role: .destructive) { SpotifyImporter.shared.cancel() }.disabled(!cancellable(kind, progress))
        }
    }
}

private struct MissingSection: View {
    let missing: [String]
    var body: some View {
        if !missing.isEmpty {
            Section("Not on TIDAL (\(missing.count.formatted()))") {
                ForEach(Array(missing.enumerated()), id: \.offset) { Text($0.element) }
            }
        }
    }
}

/// Follows the import from anywhere in the app, above the bottom bar; a tap opens its sheet.
struct SpotifyImportPill: View {
    @State private var importer = SpotifyImporter.shared

    static let height: CGFloat = 54

    var body: some View {
        HStack(spacing: 10) {
            Button { importer.sheet = kind } label: {
                HStack(spacing: 10) {
                    badge
                    VStack(alignment: .leading, spacing: 0) {
                        Text(lines.title).font(.subheadline.weight(.semibold)).lineLimit(1)
                        Text(lines.detail).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                    }
                    Spacer(minLength: 0)
                }
                .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .accessibilityHint("Shows details")
            if case .running = importer.state {
                Image(systemName: "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(.secondary).frame(width: 44, height: 44)
            } else {
                Button { importer.reset() } label: {
                    Image(systemName: "xmark").font(.footnote.weight(.semibold)).foregroundStyle(.secondary).frame(width: 44, height: 44)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Dismiss")
            }
        }
        .padding(.leading, 12).padding(.trailing, 6)
        .frame(height: Self.height)
        .glassEffect(.regular.interactive(), in: .capsule)
    }

    /// Not while idle, nor while its sheet is open.
    static func shows(_ importer: SpotifyImporter) -> Bool {
        if case .idle = importer.state { return false }
        return importer.sheet == nil
    }

    private var kind: SpotifyImporter.Kind {
        switch importer.state {
        case .running(let kind, _), .failed(let kind, _): kind
        case .done(.playlist): .playlist
        case .done(.likedSongs), .idle: .likedSongs
        }
    }

    private var lines: (title: String, detail: String) {
        switch importer.state {
        case .idle: ("", "")
        case .running(let kind, let progress): (kind.importingTitle, progressLabel(progress, kind: kind))
        case .failed(_, let message): ("Import failed", message)
        case .done(.playlist(let report)): ("“\(report.name)” imported", details(report.missing.count))
        case .done(.likedSongs(let report)): ("\(report.added.formatted()) Liked Songs added", details(report.missing.count))
        }
    }

    private func details(_ missing: Int) -> String {
        missing == 0 ? "Tap for details" : "\(missing.formatted()) not on TIDAL · Tap for details"
    }

    @ViewBuilder
    private var badge: some View {
        switch importer.state {
        case .running(_, let progress):
            if let progress, progress.total > 0 {
                Ring(fraction: Double(progress.done) / Double(progress.total))
            } else {
                Ring(fraction: nil)
            }
        case .failed:
            Image(systemName: "exclamationmark").font(.footnote.weight(.bold)).foregroundStyle(.white).frame(width: 30, height: 30).background(.red, in: .circle)
        default:
            Image(systemName: "checkmark").font(.footnote.weight(.bold)).foregroundStyle(.white).frame(width: 30, height: 30).background(.blue, in: .circle)
        }
    }
}

/// The share of the stage that is done, or a turning arc while its size is unknown.
private struct Ring: View {
    let fraction: Double?
    @State private var turning = false

    var body: some View {
        ZStack {
            Circle().stroke(.white.opacity(0.4), lineWidth: 2.5)
            Circle()
                .trim(from: 0, to: fraction ?? 0.18)
                .stroke(.blue, style: StrokeStyle(lineWidth: 2.5, lineCap: .round))
                .rotationEffect(.degrees(fraction == nil && turning ? 270 : -90))
                .animation(fraction == nil ? .linear(duration: 1).repeatForever(autoreverses: false) : .default, value: turning)
                .animation(.default, value: fraction)
        }
        .frame(width: 25, height: 25)
        .frame(width: 30, height: 30)
        .onAppear { turning = true }
    }
}

extension SpotifyImporter.Kind {
    var importingTitle: String {
        switch self {
        case .playlist: "Importing Spotify playlist"
        case .likedSongs: "Importing Liked Songs"
        }
    }
}

/// A playlist import always finishes saving, so that a cancel never leaves half a playlist.
private func cancellable(_ kind: SpotifyImporter.Kind, _ progress: ImportProgress?) -> Bool {
    kind == .likedSongs || progress?.stage != .saving
}

private func progressLabel(_ progress: ImportProgress?, kind: SpotifyImporter.Kind) -> String {
    let stage = switch progress?.stage {
    case nil, .reading: "Reading from Spotify"
    case .matching: "Finding tracks on TIDAL"
    case .saving: kind == .playlist ? "Creating the playlist" : "Adding to My Collection"
    }
    guard let progress, progress.total > 0, !(kind == .playlist && progress.stage == .saving) else { return "\(stage)…" }
    return "\(stage) · \(progress.done.formatted()) of \(progress.total.formatted())"
}
