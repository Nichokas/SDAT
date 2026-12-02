import SwiftUI

/// Name and description of a playlist, inside the navigation stack of its sheet. `save` closes it when it succeeds.
struct PlaylistForm: View {
    let title: String
    let action: String
    @State var draft: PlaylistDraft
    let save: @MainActor (PlaylistDraft) async throws -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var saving = false
    @State private var error: String?
    @FocusState private var nameFocused: Bool

    var body: some View {
        Form {
            Section {
                TextField("Name", text: $draft.name).focused($nameFocused)
            } footer: {
                if draft.nameTooLong { Text("At most \(PlaylistDraft.maxName) characters.") }
            }
            Section {
                TextField("Description (optional)", text: $draft.description, axis: .vertical).lineLimit(3...8)
            } footer: {
                if draft.descriptionTooLong { Text("At most \(PlaylistDraft.maxDescription) characters.") }
            }
            if let error { ErrorBanner(text: error) }
        }
        .disabled(saving)
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
        .navigationBarBackButtonHidden()
        .toolbar {
            ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() }.disabled(saving) }
            ToolbarItem(placement: .confirmationAction) {
                if saving { ProgressView() } else { Button(action, action: submit).disabled(!draft.isValid) }
            }
        }
        .interactiveDismissDisabled(saving)
        .onAppear { nameFocused = draft.name.isEmpty }
    }

    private func submit() {
        guard !saving, draft.isValid else { return }
        saving = true
        error = nil
        Task {
            do {
                try await save(draft)
            } catch {
                saving = false
                if !(error is CancellationError) { self.error = playlistMessage(error) }
            }
        }
    }
}

/// `friendlyMessage`, but with the core's own words when it refuses a change.
func playlistMessage(_ error: Error, file: StaticString = #fileID, line: UInt = #line) -> String {
    let message = friendlyMessage(error, file: file, line: line)
    if case .Other(let detail)? = error as? FfiError { return detail }
    return message
}
