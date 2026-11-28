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

    /// Last.fm names cannot contain a dot, so the old "Last.fm" fallback means the name is unknown.
    nonisolated private static func storedName() -> String? {
        guard let n = Keychain.get("lastfm.user"), !n.isEmpty, n != "Last.fm" else { return nil }
        return n
    }

    func connect() {
        guard !connecting else { return }
        connecting = true
        error = nil
        Task {
            do {
                let auth = try await lastfmBeginAuth()
                guard let url = URL(string: auth.url) else {
                    connecting = false
                    return
                }
                pending = auth
                authPage = IdentURL(url: url)
            } catch {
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
        Task {
            defer { connecting = false }
            do {
                guard let session = try await lastfmFinishAuth(token: auth.token) else {
                    error = "Last.fm access wasn't approved."
                    return
                }
                Keychain.set("lastfm.session", session.sessionKey)
                Keychain.set("lastfm.user", session.name)
                name = session.name
                hasSession = true
                error = nil
                Preferences.shared.scrobbleLastFm = true
            } catch { self.error = friendlyMessage(error) }
        }
    }

    func disconnect() {
        Keychain.set("lastfm.session", nil)
        Keychain.set("lastfm.user", nil)
        reload()
    }

    /// Reads the Keychain again, after a disconnect or an erase.
    func reload() {
        name = Self.storedName()
        hasSession = Keychain.get("lastfm.session") != nil
        error = nil
    }
}
