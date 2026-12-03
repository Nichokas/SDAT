import Foundation

/// What one kind of list can be sorted by, as the core's `sort.rs` has it.
protocol SortField: Hashable {
    static var addedAt: Self { get }
    /// In menu order, each with the direction it starts in.
    static var choices: [(field: Self, label: String, first: SortDirection)] { get }
}

extension TrackSort: SortField {
    static let choices: [(field: TrackSort, label: String, first: SortDirection)] = [
        (.addedAt, "Date Added", .descending), (.title, "Title", .ascending), (.artist, "Artist", .ascending),
        (.album, "Album", .ascending), (.duration, "Duration", .ascending),
    ]
}

extension AlbumSort: SortField {
    static let choices: [(field: AlbumSort, label: String, first: SortDirection)] = [
        (.addedAt, "Date Added", .descending), (.title, "Title", .ascending), (.artist, "Artist", .ascending),
        (.releaseDate, "Release Date", .descending),
    ]
}

extension ArtistSort: SortField {
    static let choices: [(field: ArtistSort, label: String, first: SortDirection)] = [
        (.addedAt, "Date Added", .descending), (.name, "Name", .ascending),
    ]
}

extension PlaylistSort: SortField {
    static let choices: [(field: PlaylistSort, label: String, first: SortDirection)] = [
        (.addedAt, "Date Added", .descending), (.name, "Name", .ascending), (.lastModifiedAt, "Last Modified", .descending),
    ]
}

protocol ListOrder: Hashable {
    associatedtype Field: SortField
    var by: Field { get set }
    var direction: SortDirection { get set }
    init(by: Field, direction: SortDirection)
}

extension TrackOrder: ListOrder {}
extension AlbumOrder: ListOrder {}
extension ArtistOrder: ListOrder {}
extension PlaylistOrder: ListOrder {}

extension ListOrder {
    /// How TIDAL lists a collection by itself.
    static var newest: Self { Self(by: .addedAt, direction: .descending) }

    /// The order after picking `field`. `nil` sends none to TIDAL, which then lists it in `standard`.
    static func picking(_ field: Field, from order: Self?, standard: Self?) -> Self? {
        var next: Self
        if let current = order ?? standard, current.by == field {
            next = current
            next.direction = current.direction == .ascending ? .descending : .ascending
        } else {
            next = Self(by: field, direction: Field.choices.first { $0.field == field }?.first ?? .ascending)
        }
        return next == standard ? nil : next
    }

    /// For the preferences.
    var key: String { (direction == .descending ? "-" : "") + "\(by)" }

    init?(key: String?) {
        guard var name = key else { return nil }
        let direction: SortDirection = name.hasPrefix("-") ? .descending : .ascending
        if direction == .descending { name.removeFirst() }
        guard let choice = Field.choices.first(where: { "\($0.field)" == name }) else { return nil }
        self.init(by: choice.field, direction: direction)
    }
}

/// What a list that loads page by page shows after its rows.
enum ListEnd: Equatable {
    case failed(String), loading, empty, none

    init(error: String?, done: Bool, isEmpty: Bool) {
        self = if let error { .failed(error) } else if !done { .loading } else if isEmpty { .empty } else { .none }
    }
}
