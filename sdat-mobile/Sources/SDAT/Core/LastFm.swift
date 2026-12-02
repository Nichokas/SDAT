import Foundation

/// The connected Last.fm account and the web sign-in that connects it, shared by Settings and Stats.
/// RootView presents `authPage`, so only one view ever shows the sign-in sheet.
@MainActor @Observable
final class LastFmAccount {
    static let shared = LastFmAccount()

    /// The Last.fm name, `nil` when it is unknown.
    private(set) var name: String? = LastFmAccount.storedName()
    /// Scrobbling can work without a name: older versions stored "Last.fm" when they could not look it up.
    private(set) var hasSession = Keychain.get("lastfm.session") != nil
    var authPage: IdentURL?
    private(set) var connecting = false
    private(set) var error: String?
    @ObservationIgnored private var pending: LastFmAuth?
    /// Bumped by `reset()`, so a sign-in still in flight after a disconnect or an erase stores nothing.
    @ObservationIgnored private var attempt = 0

    /// Last.fm names cannot contain a dot, so the old "Last.fm" fallback means the name is unknown.
    nonisolated private static func storedName() -> String? {
        guard let n = Keychain.get("lastfm.user"), !n.isEmpty, n != "Last.fm" else { return nil }
        return n
    }

    func connect() {
        guard !connecting else { return }
        connecting = true
        error = nil
        let id = attempt
        Task {
            do {
                let auth = try await lastfmBeginAuth()
                guard id == attempt else { return }
                guard let url = URL(string: auth.url) else {
                    connecting = false
                    return
                }
                pending = auth
                authPage = IdentURL(url: url)
            } catch {
                guard id == attempt else { return }
                self.error = friendlyMessage(error)
                connecting = false
            }
        }
    }

    /// Called when the sign-in page closes: finishes the handshake.
    func finish() {
        guard let auth = pending else {
            connecting = false
            return
        }
        pending = nil
        let id = attempt
        Task {
            defer { if id == attempt { connecting = false } }
            do {
                let session = try await lastfmFinishAuth(token: auth.token)
                guard id == attempt else { return }
                guard let session else {
                    error = "Last.fm access wasn't approved."
                    return
                }
                Keychain.set("lastfm.session", session.sessionKey)
                Keychain.set("lastfm.user", session.name)
                name = session.name
                hasSession = true
                error = nil
                Preferences.shared.scrobbleLastFm = true
            } catch {
                if id == attempt { self.error = friendlyMessage(error) }
            }
        }
    }

    func disconnect() {
        clearConnection()
        reset()
    }

    /// Last.fm rejects older sessions, for example those made with the previous app key.
    func forgetRejectedSession(_ error: Error, _ sessionKey: String) {
        guard case FfiError.LastFm(code: 9, _) = error,
              Keychain.get("lastfm.session") == sessionKey else { return }
        clearConnection()
        reload()
    }

    private func clearConnection() {
        Keychain.set("lastfm.session", nil)
        Keychain.set("lastfm.user", nil)
        StatsStore.shared.reset()
        lastfmStatsForget()
    }

    /// After a disconnect or an erase: drops a sign-in in flight, closes its sheet and reads the Keychain again.
    func reset() {
        attempt &+= 1
        pending = nil
        authPage = nil
        connecting = false
        reload()
    }

    /// Reads the Keychain again without interrupting sign-in.
    private func reload() {
        name = Self.storedName()
        hasSession = Keychain.get("lastfm.session") != nil
        error = nil
    }
}
