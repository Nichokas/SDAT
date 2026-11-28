import Foundation

/// One library transfer with another TIDAL account at a time, from that account's device login to the
/// report; it keeps running while its sheet is closed. The other account's token never leaves this run.
@MainActor @Observable
final class AccountTransfer {
    enum State {
        case idle
        /// The login is `nil` until TIDAL hands out its code.
        case signingIn(TransferDirection, DeviceLogin?)
        /// `nil` until the core reports its first step.
        case running(TransferDirection, TransferProgress?)
        case done(TransferDirection, TransferReport)
        case failed(String)
    }

    static let shared = AccountTransfer()
    private(set) var state = State.idle
    /// A cleared attempt reports nothing: its sign-in may outlive the clear.
    @ObservationIgnored private var attempt: UUID?
    @ObservationIgnored private var job: LibraryTransfer?

    func start(_ direction: TransferDirection) {
        switch state {
        case .idle, .failed: break
        case .signingIn, .running, .done: return
        }
        let attempt = UUID()
        self.attempt = attempt
        state = .signingIn(direction, nil)
        Task {
            let token: String
            do {
                let login = try await startDeviceLogin()
                guard self.attempt == attempt else { login.cancel(); return }
                state = .signingIn(direction, login)
                token = try await login.wait().refreshToken
            } catch {
                guard self.attempt == attempt else { return }
                self.attempt = nil
                // The core's words for an expired code; TIDAL's other refusals keep their own message.
                let message = if case FfiError.Other(let detail) = error, detail == "linking session expired" {
                    "The code expired. Start again."
                } else {
                    friendlyMessage(error)
                }
                state = .failed(message)
                return
            }
            guard self.attempt == attempt else { return }
            let job = libraryTransfer(otherRefreshToken: token, direction: direction)
            self.job = job
            state = .running(direction, nil)
            let result: State
            do {
                result = .done(direction, try await job.run(listener: TransferBridge(job: job)))
            } catch FfiError.Cancelled {
                result = .idle
            } catch FfiError.Other(let detail) {
                // The core words its own refusals, such as the signed-in account given as the other one, for the user.
                result = .failed(detail)
            } catch {
                result = .failed(friendlyMessage(error))
            }
            guard self.job === job else { return }
            self.job = nil
            self.attempt = nil
            state = result
            // A cancelled or failed import may have saved part of the library too.
            if direction == .import {
                Favs.shared.forget()
                await OwnPlaylists.shared.load(force: true)
            }
        }
    }

    /// Before the transfer runs, nothing was written yet, so a cancel just forgets the sign-in. A running
    /// transfer stops at its next step and keeps what it saved.
    func cancel() {
        if case .running = state { job?.cancel() } else { clear() }
    }

    /// Sign-out: stops the transfer and forgets its result, which belong to the account.
    func clear() {
        if case .signingIn(_, let login?) = state { login.cancel() }
        job?.cancel()
        job = nil
        attempt = nil
        state = .idle
    }

    /// Forgets a finished transfer, so the sheet offers both directions again.
    func reset() {
        switch state {
        case .done, .failed: state = .idle
        case .idle, .signingIn, .running: break
        }
    }

    fileprivate func progressed(_ progress: TransferProgress, job: LibraryTransfer) {
        if self.job === job, case .running(let direction, _) = state { state = .running(direction, progress) }
    }
}

/// Callbacks arrive on core threads; hop to the main actor.
private final class TransferBridge: TransferListener {
    private let job: LibraryTransfer
    init(job: LibraryTransfer) { self.job = job }
    func onProgress(progress: TransferProgress) {
        let job = job
        Task { @MainActor in AccountTransfer.shared.progressed(progress, job: job) }
    }
}
