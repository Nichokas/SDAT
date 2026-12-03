//! The orders TIDAL can list a collection or a playlist in: one enum per kind of list, so a
//! list cannot be asked for an order it does not have.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Ascending,
    Descending,
}

/// What to sort a list by, and which way. Displays as TIDAL's `sort` value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Order<K> {
    pub by: K,
    pub direction: SortDirection,
}

impl<K: SortKey> fmt::Display for Order<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = match self.direction {
            SortDirection::Ascending => "",
            SortDirection::Descending => "-",
        };
        write!(f, "{sign}{}", self.by.field())
    }
}

/// Newest first, as TIDAL lists a collection by itself.
impl<K: CollectionKey> Default for Order<K> {
    fn default() -> Self {
        Order { by: K::ADDED_AT, direction: SortDirection::Descending }
    }
}

pub trait SortKey: Copy {
    /// TIDAL's name for it.
    fn field(self) -> &'static str;
}

/// A [`SortKey`] of one of the user's collections.
pub trait CollectionKey: SortKey {
    /// The collection, as TIDAL's `userCollection{COLLECTION}` resources name it.
    const COLLECTION: &'static str;
    const ADDED_AT: Self;
}

/// For favourite songs and the songs of a playlist. A playlist's own order is not one of these:
/// it is the order the user arranges, and the only one songs can be moved in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackSort {
    AddedAt,
    Title,
    Artist,
    Album,
    Duration,
}

impl SortKey for TrackSort {
    fn field(self) -> &'static str {
        match self {
            TrackSort::AddedAt => "addedAt",
            TrackSort::Title => "title",
            TrackSort::Artist => "artists.name",
            TrackSort::Album => "albums.title",
            TrackSort::Duration => "duration",
        }
    }
}

impl CollectionKey for TrackSort {
    const COLLECTION: &'static str = "Tracks";
    const ADDED_AT: Self = TrackSort::AddedAt;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlbumSort {
    AddedAt,
    Title,
    Artist,
    ReleaseDate,
}

impl SortKey for AlbumSort {
    fn field(self) -> &'static str {
        match self {
            AlbumSort::AddedAt => "addedAt",
            AlbumSort::Title => "title",
            AlbumSort::Artist => "artists.name",
            AlbumSort::ReleaseDate => "releaseDate",
        }
    }
}

impl CollectionKey for AlbumSort {
    const COLLECTION: &'static str = "Albums";
    const ADDED_AT: Self = AlbumSort::AddedAt;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtistSort {
    AddedAt,
    Name,
}

impl SortKey for ArtistSort {
    fn field(self) -> &'static str {
        match self {
            ArtistSort::AddedAt => "addedAt",
            ArtistSort::Name => "name",
        }
    }
}

impl CollectionKey for ArtistSort {
    const COLLECTION: &'static str = "Artists";
    const ADDED_AT: Self = ArtistSort::AddedAt;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaylistSort {
    AddedAt,
    Name,
    LastModifiedAt,
}

impl SortKey for PlaylistSort {
    fn field(self) -> &'static str {
        match self {
            PlaylistSort::AddedAt => "addedAt",
            PlaylistSort::Name => "name",
            PlaylistSort::LastModifiedAt => "lastModifiedAt",
        }
    }
}

impl CollectionKey for PlaylistSort {
    const COLLECTION: &'static str = "Playlists";
    const ADDED_AT: Self = PlaylistSort::AddedAt;
}
