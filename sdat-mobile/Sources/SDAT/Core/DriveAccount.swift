import Foundation

/// The Google Drive connection that shares the stats of the plays recorded by SDAT between the user's devices.
@MainActor @Observable
final class DriveAccount {
    static let shared = DriveAccount()
    nonisolated private static let key = "drive.connection"

    private(set) var connected = Keychain.get(DriveAccount.key) != nil
    /// The code to show, while Google waits for it.
    private(set) var login: DriveLogin?
    private(set) var error: String?
    /// A cancelled attempt stores nothing: its sign-in may outlive the cancel.
    private var attempt: UUID?
    var connecting: Bool { attempt != nil }

    func connect() {
        guard attempt == nil else { return }
        let attempt = UUID()
        self.attempt = attempt
        error = nil
        Task {
            do {
                let login = try await statsDriveConnect()
                guard self.attempt == attempt else { return }
                self.login = login
                let connection = try await login.wait()
                guard self.attempt == attempt else { return }
                // It names this device: a phone restored from its backup must connect under a name of its own.
                if Keychain.set(Self.key, connection, thisDeviceOnly: true) {
                    connected = true
                } else {
                    error = "Couldn't save the Google Drive connection to the Keychain."
                }
            } catch {
                guard self.attempt == attempt else { return }
                // Only for the diagnostics log: its words are about TIDAL.
                _ = friendlyMessage(error)
                self.error = if case FfiError.Network = error {
                    "Can't reach Google. Check your connection."
                } else {
                    "Couldn't connect Google Drive. Please try again."
                }
            }
            self.attempt = nil
            login = nil
            await sync()
        }
    }

    func cancel() {
        attempt = nil
        login?.cancel()
        login = nil
    }

    func disconnect() {
        Keychain.set(Self.key, nil)
        connected = false
        statsDriveForget()
    }

    /// After an erase, which wiped the Keychain: drops a sign-in in flight too.
    func reset() {
        cancel()
        error = nil
        connected = Keychain.get(Self.key) != nil
    }

    /// Uploads the new plays of this device and shows the ones other devices added. Does nothing while disconnected.
    func sync() async {
        let generation = statsDriveGeneration()
        guard let used = Keychain.get(Self.key) else { return }
        do {
            if try await statsDriveSync(generation: generation, connection: used) { await StatsStore.shared.reloadDevice() }
        } catch FfiError.NotSignedIn {
            // The user may have disconnected, or connected again, meanwhile.
            guard Keychain.get(Self.key) == used else { return }
            disconnect()
            Chrome.shared.flash("Google Drive was disconnected. Connect it again in Settings")
            await StatsStore.shared.reloadDevice()
        } catch {}
    }
}
