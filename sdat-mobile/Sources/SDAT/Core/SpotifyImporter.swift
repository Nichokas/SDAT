import Foundation

/// One Spotify import at a time, of a playlist or of the Liked Songs; it keeps running while its sheet is
/// closed, and the pill above the bottom bar follows it and opens the sheet.
@MainActor @Observable
final class SpotifyImporter {
    enum Kind: Identifiable {
        case playlist, likedSongs
        var id: Self { self }
    }

    enum Outcome {
        case playlist(ImportReport)
        case likedSongs(LikedSongsReport)
    }

    enum State {
        case idle
        /// `progress` is `nil` until the core reports its first step.
        case running(Kind, ImportProgress?)
        case done(Outcome)
        case failed(Kind, String)
    }

    static let shared = SpotifyImporter()
    private(set) var state = State.idle
    /// The sheet shown over the app, or `nil`.
    var sheet: Kind?
    /// Identifies the running import, so a cleared one reports nothing.
    private var running: AnyObject?
    private var cancelRunning: (() -> Void)?

    func startPlaylist(link: String) {
        let job = spotifyImport(link: link)
        start(.playlist, job: job, cancel: job.cancel) { .playlist(try await job.run(listener: $0)) }
    }

    func startLikedSongs(library: Data) {
        let job = spotifyLikedSongsImport(library: library)
        start(.likedSongs, job: job, cancel: job.cancel) { .likedSongs(try await job.run(listener: $0)) }
    }

    private func start(_ kind: Kind, job: AnyObject, cancel: @escaping () -> Void, run: @escaping (ImportListener) async throws -> Outcome) {
        if case .running = state { return }
        running = job
        cancelRunning = cancel
        state = .running(kind, nil)
        Task {
            let result: State
            do {
                result = .done(try await run(ImportBridge(job: job, kind: kind)))
            } catch FfiError.Cancelled {
                result = .idle
            } catch FfiError.Other(let detail) {
                // The core words the import's own failures (a private playlist, the wrong file) for the user.
                result = .failed(kind, detail)
            } catch {
                result = .failed(kind, friendlyMessage(error))
            }
            // An import the account's sign-out cleared reports nothing to the next account.
            guard running === job else { return }
            running = nil
            cancelRunning = nil
            state = result
            if case .idle = result { return }
            // A failed import may have written part of its result too.
            switch kind {
            case .playlist: await OwnPlaylists.shared.load(force: true)
            case .likedSongs: Favs.shared.forget()
            }
        }
    }

    /// Sign-out: stops the import and forgets its result, which belong to the account.
    func clear() {
        cancelRunning?()
        running = nil
        cancelRunning = nil
        state = .idle
        sheet = nil
    }

    func cancel() { cancelRunning?() }

    /// Forgets a finished import, so its sheet asks for a link or a file again.
    func reset() {
        if case .running = state { return }
        state = .idle
    }

    fileprivate func progressed(_ progress: ImportProgress, kind: Kind, job: AnyObject) {
        if running === job { state = .running(kind, progress) }
    }
}

/// Callbacks arrive on core threads; hop to the main actor.
private final class ImportBridge: ImportListener, @unchecked Sendable {
    private let job: AnyObject
    private let kind: SpotifyImporter.Kind
    init(job: AnyObject, kind: SpotifyImporter.Kind) { self.job = job; self.kind = kind }
    func onProgress(progress: ImportProgress) {
        let (job, kind) = (job, kind)
        Task { @MainActor in SpotifyImporter.shared.progressed(progress, kind: kind, job: job) }
    }
}
