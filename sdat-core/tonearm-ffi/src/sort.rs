//! The order of the collection lists and of a playlist's songs.

use tonearm_core::sort;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SortDirection {
    Ascending,
    Descending,
}

impl From<SortDirection> for sort::SortDirection {
    fn from(d: SortDirection) -> Self {
        match d {
            SortDirection::Ascending => Self::Ascending,
            SortDirection::Descending => Self::Descending,
        }
    }
}

macro_rules! order {
    ($(#[$m:meta])* $order:ident, $key:ident { $($variant:ident),+ }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
        pub enum $key {
            $($variant),+
        }

        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
        pub struct $order {
            pub by: $key,
            pub direction: SortDirection,
        }

        impl From<$order> for sort::Order<sort::$key> {
            fn from(o: $order) -> Self {
                let by = match o.by {
                    $($key::$variant => sort::$key::$variant),+
                };
                Self { by, direction: o.direction.into() }
            }
        }
    };
}

order!(/** An order of favourite songs or of a playlist's songs. */ TrackOrder, TrackSort { AddedAt, Title, Artist, Album, Duration });
order!(/** An order of the collection's albums. */ AlbumOrder, AlbumSort { AddedAt, Title, Artist, ReleaseDate });
order!(/** An order of the collection's artists. */ ArtistOrder, ArtistSort { AddedAt, Name });
order!(/** An order of the collection's playlists. */ PlaylistOrder, PlaylistSort { AddedAt, Name, LastModifiedAt });
