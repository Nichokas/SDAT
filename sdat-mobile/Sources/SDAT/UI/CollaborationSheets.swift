import SwiftUI
import UIKit

/// The collection's Playlists page, with the entries to create a playlist and to join one someone shared.
struct CollectionPlaylistsPage: View {
    @State private var showJoin = false
    @State private var showNew = false
    @State private var joined = 0

    /// Only TIDAL knows the place of a playlist created here in another order than newest first.
    private var placed: Int { Preferences.shared.playlistSort == nil ? 0 : OwnPlaylists.shared.edits.created.count }

    var body: some View {
        SortedList(saved: \.playlistSort) { order in PagedPlaylists(title: "Playlists", makePager: { collectionPlaylists(order: order) }, withCreated: order == nil) }
            .id("\(Favs.shared.revision)-\(joined)-\(placed)")
            .toolbar {
                Button { showJoin = true } label: { Image(systemName: "person.2") }
                    .accessibilityLabel("Join a shared playlist")
                Button { showNew = true } label: { Image(systemName: "plus") }
                    .accessibilityLabel("New Playlist")
            }
            .sheet(isPresented: $showNew) {
                NavigationStack {
                    PlaylistForm(title: "New Playlist", action: "Create", draft: PlaylistDraft()) { draft in
                        let new = try await OwnPlaylists.shared.create(draft)
                        showNew = false
                        Chrome.shared.push(.playlist(new.id))
                    }
                }
            }
            .sheet(isPresented: $showJoin) { JoinPlaylistSheet(onJoined: { joined += 1 }) }
    }
}

/// Who can edit a playlist, and the invitation link that adds more people.
struct CollaboratorsSheet: View {
    let playlistId: String
    let name: String
    let cover: String?
    let trackCount: UInt32
    @Environment(\.dismiss) private var dismiss
    @State private var invite = Invite.idle
    @State private var people = People.loading
    @State private var sharing: IdentURL?
    /// Created on first use and kept, so the shared link and the QR code are one invitation.
    @State private var created: PlaylistInvite?
    @State private var showQR = false

    private enum Invite { case idle, creating, failed(String) }
    private enum People { case loading, loaded([PlaylistCollaborator]), failed(String) }

    var body: some View {
        NavigationStack {
            List {
                PlaylistSummaryRow(cover: cover, size: 52, title: name, subtitle: trackCountText(Int64(trackCount)))
                    .listRowBackground(Color.clear)
                Section {
                    Button { Task { await share() } } label: {
                        HStack {
                            Label("Share invitation link", systemImage: "square.and.arrow.up")
                            Spacer()
                            if creating { ProgressView() }
                        }
                    }
                    .disabled(creating)
                    if showQR, let created {
                        VStack(spacing: 8) {
                            QRCode(text: created.sdatLink)
                            Text("Scan it with SDAT on another device").font(.footnote).foregroundStyle(.secondary)
                        }
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 8)
                    } else {
                        Button { Task { if await invitation() != nil { showQR = true } } } label: {
                            Label("Show QR code", systemImage: "qrcode")
                        }
                        .disabled(creating)
                    }
                    if case .failed(let message) = invite { ErrorBanner(text: message) }
                } footer: {
                    Text("Anyone with the link can add and remove tracks. People who join stay when the link expires.")
                }
                Section("People") { peopleRows }
            }
            .navigationTitle("Collaborators")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) { Button("Done") { dismiss() } }
            }
        }
        .task { await loadPeople() }
        .sheet(item: $sharing) { ActivityView(url: $0.url).presentationDetents([.medium, .large]) }
    }

    private var creating: Bool {
        if case .creating = invite { true } else { false }
    }

    @ViewBuilder private var peopleRows: some View {
        switch people {
        case .loading:
            ProgressView().frame(maxWidth: .infinity)
        case .failed(let message):
            ErrorBanner(text: message)
            Button("Retry") { Task { await loadPeople() } }
        case .loaded(let list):
            ForEach(list, id: \.id) { CollaboratorRow(person: $0) }
        }
    }

    private func invitation() async -> PlaylistInvite? {
        if let created { return created }
        invite = .creating
        do {
            let new = try await createPlaylistInvite(playlistId: playlistId)
            created = new
            invite = .idle
            return new
        } catch {
            invite = .failed(friendlyMessage(error))
            return nil
        }
    }

    private func share() async {
        guard let current = await invitation() else { return }
        sharing = URL(string: current.link).map { IdentURL(url: $0) }
    }

    private func loadPeople() async {
        people = .loading
        do { people = .loaded(try await playlistCollaborators(playlistId: playlistId)) }
        catch { people = .failed(friendlyMessage(error)) }
    }
}

private struct CollaboratorRow: View {
    let person: PlaylistCollaborator

    private static let palette: [Color] = [
        Color(red: 0.275, green: 0.333, blue: 0.478), Color(red: 0.247, green: 0.435, blue: 0.451),
        Color(red: 0.541, green: 0.353, blue: 0.169), Color(red: 0.549, green: 0.184, blue: 0.353),
        Color(red: 0.169, green: 0.298, blue: 0.494), Color(red: 0.463, green: 0.263, blue: 0.545),
    ]

    var body: some View {
        HStack(spacing: 12) {
            Text(name.first.map { String($0).uppercased() } ?? "?")
                .font(.subheadline.weight(.semibold)).foregroundStyle(.white)
                .frame(width: 36, height: 36)
                .background(colour, in: .circle)
            VStack(alignment: .leading, spacing: 2) {
                Text(name)
                if let role { Text(role).font(.footnote).foregroundStyle(.secondary) }
            }
        }
    }

    /// TIDAL leaves some accounts without a name.
    private var name: String { person.name.isEmpty ? "TIDAL user" : person.name }

    /// Not `hashValue`, which differs on every launch.
    private var colour: Color {
        let h = person.id.utf8.reduce(UInt32(5381)) { $0 &* 33 &+ UInt32($1) }
        return Self.palette[Int(h % UInt32(Self.palette.count))]
    }

    private var role: String? {
        switch (person.isYou, person.isOwner) {
        case (true, true): "You · Owner"
        case (false, true): "Owner"
        case (true, false): "You"
        case (false, false): nil
        }
    }
}

/// Joins a playlist from an invitation link someone shared, pasted or opened as `link`.
struct JoinPlaylistSheet: View {
    let onJoined: () -> Void
    private let link: String
    @Environment(\.dismiss) private var dismiss
    @State private var text: String
    @State private var state = JoinState.empty
    @State private var attempt = 0

    private enum JoinState {
        case empty, invalid, loading(InviteLink), preview(PlaylistInvitePreview), failed(String), joining(PlaylistInvitePreview)
    }

    private struct Lookup: Equatable { var text: String; var attempt: Int }

    init(link: String = "", onJoined: @escaping () -> Void = {}) {
        self.onJoined = onJoined
        self.link = link
        _text = State(initialValue: link)
    }

    var body: some View {
        NavigationStack {
            List {
                Section {
                    HStack {
                        TextField("Invitation link", text: $text)
                            .keyboardType(.URL)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                        if !text.isEmpty {
                            Button { text = "" } label: { Image(systemName: "xmark.circle.fill").foregroundStyle(.secondary) }
                                .buttonStyle(.plain)
                                .accessibilityLabel("Clear")
                        }
                    }
                    .disabled(joinInFlight)
                } footer: {
                    Text("Paste the invitation link someone shared with you.")
                }
                status
            }
            .navigationTitle("Join Playlist")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() }.disabled(joinInFlight) }
            }
            .safeAreaInset(edge: .bottom) {
                Button { if let invite = joinable { Task { await join(invite) } } } label: {
                    Group {
                        if joinInFlight { ProgressView().tint(.white) } else { Text("Join") }
                    }
                    .font(.headline).frame(maxWidth: .infinity, minHeight: 34)
                }
                .buttonStyle(.glassProminent)
                .tint(.blue)
                .controlSize(.large)
                .disabled(joinable == nil)
                .padding(.horizontal, 16).padding(.bottom, 8)
            }
            .task(id: Lookup(text: text, attempt: attempt)) { await resolve() }
        }
        .presentationDetents([.medium, .large])
        .interactiveDismissDisabled(joinInFlight)
    }

    @ViewBuilder private var status: some View {
        switch state {
        case .empty:
            EmptyView()
        case .invalid:
            Section { ErrorBanner(text: "This isn't a TIDAL invitation link.") }
        case .loading:
            Section { ProgressView().frame(maxWidth: .infinity) }
        case .preview(let found), .joining(let found):
            Section {
                InvitedPlaylistRow(preview: found)
            } footer: {
                Text(found.ownerName.isEmpty
                     ? "You're invited to add and remove tracks."
                     : "\(found.ownerName) invites you to add and remove tracks.")
            }
        case .failed(let message):
            Section {
                ErrorBanner(text: message)
                Button("Try again") { attempt += 1 }
            }
        }
    }

    private var joinable: PlaylistInvitePreview? {
        if case .preview(let found) = state { found } else { nil }
    }

    private var joinInFlight: Bool {
        if case .joining = state { true } else { false }
    }

    private func resolve() async {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { state = .empty; return }
        guard let link = parseInviteLink(text: trimmed) else { state = .invalid; return }
        state = .loading(link)
        // Typing a link by hand matches a code before it is complete.
        try? await Task.sleep(for: .milliseconds(300))
        guard !Task.isCancelled else { return }
        do {
            let found = try await playlistInvitePreview(code: link.code)
            if !Task.isCancelled { state = .preview(found) }
        } catch {
            if !Task.isCancelled { state = .failed(message(for: error)) }
        }
    }

    private func join(_ found: PlaylistInvitePreview) async {
        state = .joining(found)
        do {
            try await joinPlaylist(inviteId: found.inviteId, playlistId: found.playlistId)
            await OwnPlaylists.shared.load(force: true)
            dismiss()
            onJoined()
            // Cleared before the player closes, or the root would present the link's sheet again; a link
            // opened since then keeps its sheet. Joined over the player, the playlist would open behind it.
            if Chrome.shared.joinPlaylistLink?.url.absoluteString == link { Chrome.shared.joinPlaylistLink = nil }
            Chrome.shared.showPlayer = false
            Chrome.shared.push(.playlist(found.playlistId))
            Chrome.shared.flash("Joined \(found.name)")
        } catch { state = .failed(message(for: error)) }
    }

    private func message(for error: Error) -> String {
        if let e = error as? FfiError, case .Http(let status, _) = e, status == 404 || status == 410 {
            return "This invitation has expired or was removed."
        }
        return friendlyMessage(error)
    }
}

private struct InvitedPlaylistRow: View {
    let preview: PlaylistInvitePreview
    @State private var cover: String?

    var body: some View {
        PlaylistSummaryRow(
            cover: cover, size: 64, title: preview.name,
            subtitle: [preview.ownerName, trackCountText(preview.trackCount)].filter { !$0.isEmpty }.joined(separator: " · "))
            .task(id: preview.playlistId) { cover = (try? await playlist(id: preview.playlistId))?.coverUrl }
    }
}

private struct PlaylistSummaryRow: View {
    let cover: String?
    let size: CGFloat
    let title: String
    let subtitle: String

    var body: some View {
        HStack(spacing: 12) {
            Cover(url: cover, size: size, radius: 8)
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.headline)
                Text(subtitle).font(.subheadline).foregroundStyle(.secondary)
            }
        }
    }
}

private func trackCountText(_ count: Int64) -> String {
    count == 1 ? "1 track" : "\(count) tracks"
}

/// The system share sheet, for a link that only exists after an async call (`ShareLink` needs it up front).
private struct ActivityView: UIViewControllerRepresentable {
    let url: URL
    func makeUIViewController(context: Context) -> UIActivityViewController {
        UIActivityViewController(activityItems: [url], applicationActivities: nil)
    }
    func updateUIViewController(_ vc: UIActivityViewController, context: Context) {}
}
