import Network
import Observation

/// The OS network path and the services the core last failed to reach, watched from launch: the
/// offline indicators and Listen Together's lock read them.
@MainActor @Observable
final class Connectivity {
    static let shared = Connectivity()

    private(set) var online = true
    private(set) var health = ServiceHealth(tidalOffline: false, lastfmOffline: false, listenbrainzOffline: false)
    @ObservationIgnored private let monitor = NWPathMonitor()

    private init() {
        monitor.pathUpdateHandler = { [weak self] path in
            Task { @MainActor in self?.pathChanged(path.status == .satisfied) }
        }
        monitor.start(queue: .main)
        // The core only records failures; polling it is a few atomic loads.
        Task {
            while true {
                poll()
                try? await Task.sleep(for: .seconds(1))
            }
        }
    }

    private func pathChanged(_ satisfied: Bool) {
        // Failures seen on the previous network say nothing about this one; the next failed call sets them again.
        if satisfied { resetServiceHealth() }
        online = satisfied
        if satisfied { Live.shared.resumeDeferredWork() }
        poll()
    }

    private func poll() {
        let h = serviceHealth()
        if h != health { health = h }
    }
}
