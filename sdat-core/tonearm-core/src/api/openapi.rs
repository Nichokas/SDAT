//! JSON:API models of the TIDAL `OpenAPI` (openapi.tidal.com/v2).

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

fn de_null_default<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// Removes `null` object members recursively so `#[serde(default)]` fills them in,
/// matching Go's encoding/json where null leaves the zero value.
pub fn strip_nulls(v: &mut Value) {
    match v {
        Value::Object(m) => {
            m.retain(|_, x| !x.is_null());
            m.values_mut().for_each(strip_nulls);
        }
        Value::Array(a) => a.iter_mut().for_each(strip_nulls),
        _ => {}
    }
}

pub fn from_value_lenient<T: DeserializeOwned>(mut v: Value) -> serde_json::Result<T> {
    strip_nulls(&mut v);
    serde_json::from_value(v)
}

pub fn from_slice_lenient<T: DeserializeOwned>(b: &[u8]) -> serde_json::Result<T> {
    serde_json::from_slice(b).or_else(|_| from_value_lenient(serde_json::from_slice(b)?))
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, bound(deserialize = "D: Default + Deserialize<'de>"))]
pub struct Response<D> {
    #[serde(deserialize_with = "de_null_default")]
    pub data: D,
    pub included: IncludedObjects,
    #[serde(deserialize_with = "de_null_default")]
    pub links: Links,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Links {
    pub meta: Option<LinksMeta>,
    pub next: Option<String>,
    #[serde(rename = "self", deserialize_with = "de_null_default")]
    pub self_: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LinksMeta {
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Relationship {
    #[serde(deserialize_with = "de_null_default")]
    pub id: String,
    pub meta: Option<serde_json::Map<String, Value>>,
    #[serde(rename = "type", deserialize_with = "de_null_default")]
    pub type_: String,
}

pub type Relationships = Response<Vec<Relationship>>;

#[derive(Debug, Clone)]
enum IncludedBody {
    Album(Box<AlbumData>),
    Artist(Box<ArtistData>),
    Artwork(ArtworkData),
    Genre(GenreData),
    Lyrics(LyricsData),
    Playlist(Box<PlaylistData>),
    Track(Box<TrackData>),
    Raw(Value),
}

#[derive(Debug, Clone)]
pub struct IncludedObject {
    pub id: String,
    pub type_: String,
    body: IncludedBody,
}

impl IncludedObject {
    pub fn deserialize_lenient<T: DeserializeOwned>(&self) -> Option<T> {
        match &self.body {
            IncludedBody::Raw(v) => from_value_lenient(v.clone()).ok(),
            _ => None,
        }
    }

    pub(crate) fn as_album(&self) -> Option<&AlbumData> {
        match &self.body {
            IncludedBody::Album(d) => Some(d),
            _ => None,
        }
    }

    pub(crate) fn as_artist(&self) -> Option<&ArtistData> {
        match &self.body {
            IncludedBody::Artist(d) => Some(d),
            _ => None,
        }
    }

    pub(crate) fn as_artwork(&self) -> Option<&ArtworkData> {
        match &self.body {
            IncludedBody::Artwork(d) => Some(d),
            _ => None,
        }
    }

    pub(crate) fn as_genre(&self) -> Option<&GenreData> {
        match &self.body {
            IncludedBody::Genre(d) => Some(d),
            _ => None,
        }
    }

    pub(crate) fn as_lyrics(&self) -> Option<&LyricsData> {
        match &self.body {
            IncludedBody::Lyrics(d) => Some(d),
            _ => None,
        }
    }

    pub(crate) fn as_playlist(&self) -> Option<&PlaylistData> {
        match &self.body {
            IncludedBody::Playlist(d) => Some(d),
            _ => None,
        }
    }

    pub(crate) fn as_track(&self) -> Option<&TrackData> {
        match &self.body {
            IncludedBody::Track(d) => Some(d),
            _ => None,
        }
    }
}

#[derive(Debug, Default)]
struct IncludedIndex {
    objects: Vec<IncludedObject>,
    /// Grouped by object type then id for O(1) dedup and zero-allocation lookups.
    by_type: HashMap<String, HashMap<String, usize>>,
}

/// Included objects, de-duplicated by `(type, id)` with their fields merged.
///
/// Mirrors the Go implementation (`jsons.Merge`) and is shared via `Arc` because
/// every object read out of a response carries all of its included objects.
#[derive(Debug, Clone, Default)]
pub struct IncludedObjects(Arc<IncludedIndex>);

fn merge_json(a: &mut Value, b: Value) {
    match (a, b) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                match a.get_mut(&k) {
                    Some(existing) => merge_json(existing, v),
                    None => {
                        a.insert(k, v);
                    }
                }
            }
        }
        (Value::Array(a), Value::Array(b)) => a.extend(b),
        (a, b) => {
            if !b.is_null() {
                *a = b;
            }
        }
    }
}

fn merge_rels(dst: &mut Relationships, src: Relationships) {
    if !src.data.is_empty() {
        dst.data.extend(src.data);
    }
    if src.links.next.is_some() {
        dst.links.next = src.links.next;
    }
    if src.links.meta.is_some() {
        dst.links.meta = src.links.meta;
    }
    if !src.links.self_.is_empty() {
        dst.links.self_ = src.links.self_;
    }
}

struct ParsedIncluded {
    id: String,
    type_: String,
    body: IncludedBody,
    has_attrs: bool,
    has_rels: bool,
}

impl ParsedIncluded {
    fn merge_into(self, dst: &mut IncludedObject) {
        match (&mut dst.body, self.body) {
            (IncludedBody::Track(a), IncludedBody::Track(b)) => {
                if self.has_attrs {
                    a.attributes = b.attributes;
                }
                if self.has_rels {
                    merge_rels(&mut a.relationships.albums, b.relationships.albums);
                    merge_rels(&mut a.relationships.artists, b.relationships.artists);
                    merge_rels(&mut a.relationships.genres, b.relationships.genres);
                    merge_rels(&mut a.relationships.lyrics, b.relationships.lyrics);
                    merge_rels(&mut a.relationships.radio, b.relationships.radio);
                    merge_rels(&mut a.relationships.similar_tracks, b.relationships.similar_tracks);
                }
            }
            (IncludedBody::Album(a), IncludedBody::Album(b)) => {
                if self.has_attrs {
                    a.attributes = b.attributes;
                }
                if self.has_rels {
                    merge_rels(&mut a.relationships.artists, b.relationships.artists);
                    merge_rels(&mut a.relationships.cover_art, b.relationships.cover_art);
                    merge_rels(&mut a.relationships.genres, b.relationships.genres);
                    merge_rels(&mut a.relationships.items, b.relationships.items);
                }
            }
            (IncludedBody::Artist(a), IncludedBody::Artist(b)) => {
                if self.has_attrs {
                    a.attributes = b.attributes;
                }
                if self.has_rels {
                    merge_rels(&mut a.relationships.albums, b.relationships.albums);
                    merge_rels(&mut a.relationships.profile_art, b.relationships.profile_art);
                    merge_rels(&mut a.relationships.radio, b.relationships.radio);
                    merge_rels(&mut a.relationships.similar_artists, b.relationships.similar_artists);
                    merge_rels(&mut a.relationships.tracks, b.relationships.tracks);
                }
            }
            (IncludedBody::Playlist(a), IncludedBody::Playlist(b)) => {
                if self.has_attrs {
                    a.attributes = b.attributes;
                }
                if self.has_rels {
                    merge_rels(&mut a.relationships.cover_art, b.relationships.cover_art);
                    merge_rels(&mut a.relationships.items, b.relationships.items);
                    merge_rels(&mut a.relationships.owner_profiles, b.relationships.owner_profiles);
                    merge_rels(&mut a.relationships.owners, b.relationships.owners);
                }
            }
            (IncludedBody::Artwork(a), IncludedBody::Artwork(b)) => {
                if self.has_attrs {
                    a.attributes = b.attributes;
                }
            }
            (IncludedBody::Genre(a), IncludedBody::Genre(b)) => {
                if self.has_attrs {
                    a.attributes = b.attributes;
                }
            }
            (IncludedBody::Lyrics(a), IncludedBody::Lyrics(b)) => {
                if self.has_attrs {
                    a.attributes = b.attributes;
                }
            }
            (IncludedBody::Raw(a), IncludedBody::Raw(b)) => merge_json(a, b),
            _ => {}
        }
    }
}

fn is_known_type(t: &str) -> bool {
    matches!(
        t,
        OBJECT_TYPE_TRACKS
            | OBJECT_TYPE_ALBUMS
            | OBJECT_TYPE_ARTISTS
            | OBJECT_TYPE_ARTWORKS
            | OBJECT_TYPE_GENRES
            | OBJECT_TYPE_LYRICS
            | OBJECT_TYPE_PLAYLISTS
    )
}

fn decode_val_or_default<T: DeserializeOwned + Default>(v: Option<Value>) -> T {
    v.and_then(|val| from_value_lenient::<Option<T>>(val).ok().flatten()).unwrap_or_default()
}

impl<'de> Deserialize<'de> for ParsedIncluded {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{IgnoredAny, MapAccess, Visitor};

        struct ItemVisitor;
        impl<'de> Visitor<'de> for ItemVisitor {
            type Value = ParsedIncluded;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a JSON:API included object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut id = String::new();
                let mut type_ = String::new();

                let mut track_attrs: Option<TrackAttributes> = None;
                let mut track_rels: Option<TrackRelationships> = None;
                let mut album_attrs: Option<AlbumAttributes> = None;
                let mut album_rels: Option<AlbumRelationships> = None;
                let mut artist_attrs: Option<ArtistAttributes> = None;
                let mut artist_rels: Option<ArtistRelationships> = None;
                let mut artwork_attrs: Option<ArtworkAttributes> = None;
                let mut genre_attrs: Option<GenreAttributes> = None;
                let mut lyrics_attrs: Option<LyricsAttributes> = None;
                let mut playlist_attrs: Option<PlaylistAttributes> = None;
                let mut playlist_rels: Option<PlaylistRelationships> = None;

                let mut raw_attrs: Option<Value> = None;
                let mut raw_rels: Option<Value> = None;
                let mut extra: Option<serde_json::Map<String, Value>> = None;
                let mut has_attrs = false;
                let mut has_rels = false;

                while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                    match key.as_ref() {
                        "id" => {
                            id = map.next_value::<Option<String>>()?.unwrap_or_default();
                        }
                        "type" => {
                            type_ = map.next_value::<Option<String>>()?.unwrap_or_default();
                            if is_known_type(&type_) {
                                extra = None;
                            }
                        }
                        "attributes" => match type_.as_str() {
                            OBJECT_TYPE_TRACKS => {
                                track_attrs = map.next_value::<Option<TrackAttributes>>()?;
                                has_attrs = track_attrs.is_some();
                            }
                            OBJECT_TYPE_ALBUMS => {
                                album_attrs = map.next_value::<Option<AlbumAttributes>>()?;
                                has_attrs = album_attrs.is_some();
                            }
                            OBJECT_TYPE_ARTISTS => {
                                artist_attrs = map.next_value::<Option<ArtistAttributes>>()?;
                                has_attrs = artist_attrs.is_some();
                            }
                            OBJECT_TYPE_ARTWORKS => {
                                artwork_attrs = map.next_value::<Option<ArtworkAttributes>>()?;
                                has_attrs = artwork_attrs.is_some();
                            }
                            OBJECT_TYPE_GENRES => {
                                genre_attrs = map.next_value::<Option<GenreAttributes>>()?;
                                has_attrs = genre_attrs.is_some();
                            }
                            OBJECT_TYPE_LYRICS => {
                                lyrics_attrs = map.next_value::<Option<LyricsAttributes>>()?;
                                has_attrs = lyrics_attrs.is_some();
                            }
                            OBJECT_TYPE_PLAYLISTS => {
                                playlist_attrs = map.next_value::<Option<PlaylistAttributes>>()?;
                                has_attrs = playlist_attrs.is_some();
                            }
                            _ => {
                                let v = map.next_value::<Value>()?;
                                has_attrs = !v.is_null();
                                raw_attrs = Some(v);
                            }
                        },
                        "relationships" => match type_.as_str() {
                            OBJECT_TYPE_TRACKS => {
                                track_rels = map.next_value::<Option<TrackRelationships>>()?;
                                has_rels = track_rels.is_some();
                            }
                            OBJECT_TYPE_ALBUMS => {
                                album_rels = map.next_value::<Option<AlbumRelationships>>()?;
                                has_rels = album_rels.is_some();
                            }
                            OBJECT_TYPE_ARTISTS => {
                                artist_rels = map.next_value::<Option<ArtistRelationships>>()?;
                                has_rels = artist_rels.is_some();
                            }
                            OBJECT_TYPE_PLAYLISTS => {
                                playlist_rels = map.next_value::<Option<PlaylistRelationships>>()?;
                                has_rels = playlist_rels.is_some();
                            }
                            OBJECT_TYPE_ARTWORKS | OBJECT_TYPE_GENRES | OBJECT_TYPE_LYRICS => {
                                let _ = map.next_value::<IgnoredAny>()?;
                            }
                            _ => {
                                let v = map.next_value::<Value>()?;
                                has_rels = !v.is_null();
                                raw_rels = Some(v);
                            }
                        },
                        _ => {
                            if is_known_type(&type_) {
                                let _ = map.next_value::<IgnoredAny>()?;
                            } else {
                                let v = map.next_value::<Value>()?;
                                extra.get_or_insert_with(serde_json::Map::new).insert(key.into_owned(), v);
                            }
                        }
                    }
                }

                let body = match type_.as_str() {
                    OBJECT_TYPE_TRACKS => IncludedBody::Track(Box::new(TrackData {
                        id: id.clone(),
                        type_: type_.clone(),
                        attributes: track_attrs.unwrap_or_else(|| decode_val_or_default(raw_attrs)),
                        relationships: track_rels.unwrap_or_else(|| decode_val_or_default(raw_rels)),
                    })),
                    OBJECT_TYPE_ALBUMS => IncludedBody::Album(Box::new(AlbumData {
                        id: id.clone(),
                        type_: type_.clone(),
                        attributes: album_attrs.unwrap_or_else(|| decode_val_or_default(raw_attrs)),
                        relationships: album_rels.unwrap_or_else(|| decode_val_or_default(raw_rels)),
                    })),
                    OBJECT_TYPE_ARTISTS => IncludedBody::Artist(Box::new(ArtistData {
                        id: id.clone(),
                        type_: type_.clone(),
                        attributes: artist_attrs.unwrap_or_else(|| decode_val_or_default(raw_attrs)),
                        relationships: artist_rels.unwrap_or_else(|| decode_val_or_default(raw_rels)),
                    })),
                    OBJECT_TYPE_ARTWORKS => IncludedBody::Artwork(ArtworkData {
                        id: id.clone(),
                        type_: type_.clone(),
                        attributes: artwork_attrs.unwrap_or_else(|| decode_val_or_default(raw_attrs)),
                    }),
                    OBJECT_TYPE_GENRES => IncludedBody::Genre(GenreData {
                        id: id.clone(),
                        attributes: genre_attrs.unwrap_or_else(|| decode_val_or_default(raw_attrs)),
                    }),
                    OBJECT_TYPE_LYRICS => IncludedBody::Lyrics(LyricsData {
                        id: id.clone(),
                        attributes: lyrics_attrs.unwrap_or_else(|| decode_val_or_default(raw_attrs)),
                    }),
                    OBJECT_TYPE_PLAYLISTS => IncludedBody::Playlist(Box::new(PlaylistData {
                        id: id.clone(),
                        type_: type_.clone(),
                        attributes: playlist_attrs.unwrap_or_else(|| decode_val_or_default(raw_attrs)),
                        relationships: playlist_rels.unwrap_or_else(|| decode_val_or_default(raw_rels)),
                    })),
                    _ => {
                        let mut m = extra.unwrap_or_default();
                        m.insert("id".into(), Value::String(id.clone()));
                        m.insert("type".into(), Value::String(type_.clone()));
                        if let Some(a) = raw_attrs {
                            m.insert("attributes".into(), a);
                        }
                        if let Some(r) = raw_rels {
                            m.insert("relationships".into(), r);
                        }
                        IncludedBody::Raw(Value::Object(m))
                    }
                };

                Ok(ParsedIncluded { id, type_, body, has_attrs, has_rels })
            }
        }

        deserializer.deserialize_map(ItemVisitor)
    }
}

impl<'de> Deserialize<'de> for IncludedObjects {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{SeqAccess, Visitor};

        struct SeqVisitor;
        impl<'de> Visitor<'de> for SeqVisitor {
            type Value = IncludedObjects;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("an optional array of included objects")
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(IncludedObjects::default())
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(IncludedObjects::default())
            }

            fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
                deserializer.deserialize_seq(self)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut objects: Vec<IncludedObject> = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                let mut by_type: HashMap<String, HashMap<String, usize>> = HashMap::new();
                while let Some(item) = seq.next_element::<ParsedIncluded>()? {
                    let bucket = if let Some(b) = by_type.get_mut(&item.type_) {
                        b
                    } else {
                        by_type.entry(item.type_.clone()).or_default()
                    };
                    if let Some(&idx) = bucket.get(&item.id) {
                        item.merge_into(&mut objects[idx]);
                    } else {
                        let idx = objects.len();
                        bucket.insert(item.id.clone(), idx);
                        objects.push(IncludedObject { id: item.id, type_: item.type_, body: item.body });
                    }
                }
                Ok(IncludedObjects(Arc::new(IncludedIndex { objects, by_type })))
            }
        }

        deserializer.deserialize_option(SeqVisitor)
    }
}

pub const OBJECT_TYPE_ALBUMS: &str = "albums";
pub const OBJECT_TYPE_ARTISTS: &str = "artists";
pub const OBJECT_TYPE_ARTWORKS: &str = "artworks";
pub const OBJECT_TYPE_GENRES: &str = "genres";
pub const OBJECT_TYPE_LYRICS: &str = "lyrics";
pub const OBJECT_TYPE_PLAYLISTS: &str = "playlists";
pub const OBJECT_TYPE_TRACKS: &str = "tracks";

impl<'a> IntoIterator for &'a IncludedObjects {
    type Item = &'a IncludedObject;
    type IntoIter = std::slice::Iter<'a, IncludedObject>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl IncludedObjects {
    pub fn iter(&self) -> std::slice::Iter<'_, IncludedObject> {
        self.0.objects.iter()
    }

    pub fn len(&self) -> usize {
        self.0.objects.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.objects.is_empty()
    }

    pub fn from_relationships(&self, rels: &[Relationship], t: &str) -> Vec<&IncludedObject> {
        let mut found = Vec::with_capacity(rels.len());
        if !t.is_empty() {
            let Some(bucket) = self.0.by_type.get(t) else { return found };
            for rel in rels {
                if !rel.type_.is_empty() && rel.type_ != t {
                    continue;
                }
                if let Some(&idx) = bucket.get(&rel.id) {
                    found.push(&self.0.objects[idx]);
                }
            }
            return found;
        }
        for rel in rels {
            if rel.type_.is_empty() {
                for obj in &self.0.objects {
                    if obj.id == rel.id {
                        found.push(obj);
                    }
                }
            } else if let Some(&idx) = self.0.by_type.get(&rel.type_).and_then(|b| b.get(&rel.id)) {
                found.push(&self.0.objects[idx]);
            }
        }
        found
    }

    pub(crate) fn iter_typed<'a>(&'a self, rels: &'a [Relationship], t: &'a str) -> impl Iterator<Item = &'a IncludedObject> + 'a {
        let bucket = (!rels.is_empty()).then(|| self.0.by_type.get(t)).flatten();
        rels.iter().filter_map(move |rel| {
            let bucket = bucket?;
            if !rel.type_.is_empty() && rel.type_ != t {
                return None;
            }
            bucket.get(&rel.id).map(|&idx| &self.0.objects[idx])
        })
    }

    pub fn plain_artworks(&self, rels: &[Relationship]) -> Artworks {
        Artworks(self.iter_typed(rels, OBJECT_TYPE_ARTWORKS).filter_map(|o| o.as_artwork().cloned()).collect())
    }
    pub fn albums(&self, rels: &[Relationship]) -> Vec<Album> {
        self.iter_typed(rels, OBJECT_TYPE_ALBUMS)
            .filter_map(|o| o.as_album().cloned())
            .map(|data| Response { data, included: self.clone(), links: Links::default() })
            .collect()
    }
    pub fn artists(&self, rels: &[Relationship]) -> Vec<Artist> {
        self.iter_typed(rels, OBJECT_TYPE_ARTISTS)
            .filter_map(|o| o.as_artist().cloned())
            .map(|data| Response { data, included: self.clone(), links: Links::default() })
            .collect()
    }
    pub fn playlists(&self, rels: &[Relationship]) -> Vec<Playlist> {
        self.iter_typed(rels, OBJECT_TYPE_PLAYLISTS)
            .filter_map(|o| o.as_playlist().cloned())
            .map(|data| Response { data, included: self.clone(), links: Links::default() })
            .collect()
    }
    pub fn tracks(&self, rels: &[Relationship]) -> Vec<Track> {
        self.iter_typed(rels, OBJECT_TYPE_TRACKS)
            .filter_map(|o| o.as_track().cloned())
            .map(|data| Response { data, included: self.clone(), links: Links::default() })
            .collect()
    }
    pub fn track(&self, rel: &Relationship) -> Option<Track> {
        if !rel.type_.is_empty() && rel.type_ != OBJECT_TYPE_TRACKS {
            return None;
        }
        let idx = *self.0.by_type.get(OBJECT_TYPE_TRACKS)?.get(&rel.id)?;
        let data = self.0.objects[idx].as_track()?.clone();
        Some(Response { data, included: self.clone(), links: Links::default() })
    }
    pub fn plain_genres(&self, rels: &[Relationship]) -> Vec<GenreData> {
        self.iter_typed(rels, OBJECT_TYPE_GENRES).filter_map(|o| o.as_genre().cloned()).collect()
    }
    pub fn plain_lyrics(&self, rels: &[Relationship]) -> Vec<LyricsData> {
        self.iter_typed(rels, OBJECT_TYPE_LYRICS).filter_map(|o| o.as_lyrics().cloned()).collect()
    }
}

// ---------- helpers for time / duration ----------

/// Parses an ISO8601 duration such as `PT3M25S` or `P1DT2H`.
pub fn parse_iso8601_duration(s: &str) -> Option<Duration> {
    let s = s.strip_prefix('P')?;
    let mut secs = 0f64;
    let mut in_time = false;
    let mut num = String::new();
    for c in s.chars() {
        match c {
            'T' => in_time = true,
            '0'..='9' | '.' | ',' => num.push(if c == ',' { '.' } else { c }),
            _ => {
                let n: f64 = num.parse().ok()?;
                num.clear();
                secs += n * match (c, in_time) {
                    ('Y', false) => 365.0 * 86400.0,
                    ('M', false) => 30.0 * 86400.0,
                    ('W', false) => 7.0 * 86400.0,
                    ('D', false) => 86400.0,
                    ('H', true) => 3600.0,
                    ('M', true) => 60.0,
                    ('S', true) => 1.0,
                    _ => return None,
                };
            }
        }
    }
    Duration::try_from_secs_f64(secs).ok()
}

pub fn de_iso_duration<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
    let s: Option<String> = Option::deserialize(d)?;
    Ok(s.and_then(|s| parse_iso8601_duration(&s)).unwrap_or_default())
}

pub fn de_opt_iso_duration<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Duration>, D::Error> {
    let s: Option<String> = Option::deserialize(d)?;
    Ok(s.and_then(|s| parse_iso8601_duration(&s)))
}

pub type DateTime = chrono::DateTime<chrono::Utc>;

pub fn de_datetime<'de, D: Deserializer<'de>>(d: D) -> Result<Option<DateTime>, D::Error> {
    let s: Option<String> = Option::deserialize(d)?;
    Ok(s.and_then(|s| chrono::DateTime::parse_from_rfc3339(&s).ok()).map(|t| t.with_timezone(&chrono::Utc)))
}

pub fn de_date_only<'de, D: Deserializer<'de>>(d: D) -> Result<Option<chrono::NaiveDate>, D::Error> {
    let s: Option<String> = Option::deserialize(d)?;
    Ok(s.and_then(|s| chrono::NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok()))
}

// ---------- external links ----------

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ExternalLink {
    #[serde(deserialize_with = "de_null_default")]
    pub href: String,
    #[serde(deserialize_with = "de_null_default")]
    pub meta: ExternalLinkMeta,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ExternalLinkMeta {
    #[serde(rename = "type", deserialize_with = "de_null_default")]
    pub type_: String,
}

// ---------- albums ----------

pub type Album = Response<AlbumData>;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AlbumData {
    #[serde(deserialize_with = "de_null_default")]
    pub attributes: AlbumAttributes,
    #[serde(deserialize_with = "de_null_default")]
    pub id: String,
    #[serde(deserialize_with = "de_null_default")]
    pub relationships: AlbumRelationships,
    #[serde(rename = "type", deserialize_with = "de_null_default")]
    pub type_: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AlbumAttributes {
    #[serde(deserialize_with = "de_null_default")]
    pub access_type: String,
    #[serde(deserialize_with = "de_null_default")]
    pub ai: bool,
    #[serde(deserialize_with = "de_null_default")]
    pub availability: Vec<String>,
    #[serde(deserialize_with = "de_null_default")]
    pub barcode_id: String,
    #[serde(deserialize_with = "de_iso_duration")]
    pub duration: Duration,
    #[serde(deserialize_with = "de_null_default")]
    pub explicit: bool,
    #[serde(deserialize_with = "de_null_default")]
    pub external_links: Vec<ExternalLink>,
    #[serde(rename = "media_tags", deserialize_with = "de_null_default")]
    pub media_tags: Vec<String>,
    #[serde(deserialize_with = "de_null_default")]
    pub number_of_items: i64,
    #[serde(deserialize_with = "de_null_default")]
    pub number_of_volumes: i64,
    #[serde(deserialize_with = "de_null_default")]
    pub popularity: f64,
    #[serde(deserialize_with = "de_date_only")]
    pub release_date: Option<chrono::NaiveDate>,
    #[serde(deserialize_with = "de_null_default")]
    pub title: String,
    #[serde(rename = "type", deserialize_with = "de_null_default")]
    pub type_: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AlbumRelationships {
    #[serde(deserialize_with = "de_null_default")]
    pub artists: Relationships,
    #[serde(deserialize_with = "de_null_default")]
    pub cover_art: Relationships,
    #[serde(deserialize_with = "de_null_default")]
    pub genres: Relationships,
    #[serde(deserialize_with = "de_null_default")]
    pub items: Relationships,
}

// ---------- artists ----------

pub type Artist = Response<ArtistData>;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ArtistData {
    #[serde(deserialize_with = "de_null_default")]
    pub attributes: ArtistAttributes,
    #[serde(deserialize_with = "de_null_default")]
    pub id: String,
    #[serde(deserialize_with = "de_null_default")]
    pub relationships: ArtistRelationships,
    #[serde(rename = "type", deserialize_with = "de_null_default")]
    pub type_: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ArtistAttributes {
    #[serde(deserialize_with = "de_null_default")]
    pub contributions_enabled: bool,
    #[serde(deserialize_with = "de_null_default")]
    pub external_links: Vec<ExternalLink>,
    #[serde(deserialize_with = "de_null_default")]
    pub name: String,
    #[serde(deserialize_with = "de_null_default")]
    pub popularity: f64,
    #[serde(deserialize_with = "de_null_default")]
    pub spotlighted: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ArtistRelationships {
    #[serde(deserialize_with = "de_null_default")]
    pub albums: Relationships,
    #[serde(deserialize_with = "de_null_default")]
    pub profile_art: Relationships,
    #[serde(deserialize_with = "de_null_default")]
    pub radio: Relationships,
    #[serde(deserialize_with = "de_null_default")]
    pub similar_artists: Relationships,
    #[serde(deserialize_with = "de_null_default")]
    pub tracks: Relationships,
}

// ---------- artworks ----------

pub const ARTWORK_MEDIA_TYPE_IMAGE: &str = "IMAGE";
pub const ARTWORK_MEDIA_TYPE_VIDEO: &str = "VIDEO";

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ArtworkData {
    #[serde(deserialize_with = "de_null_default")]
    pub attributes: ArtworkAttributes,
    #[serde(deserialize_with = "de_null_default")]
    pub id: String,
    #[serde(rename = "type", deserialize_with = "de_null_default")]
    pub type_: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ArtworkAttributes {
    #[serde(deserialize_with = "de_null_default")]
    pub files: Vec<ArtworkFile>,
    #[serde(deserialize_with = "de_null_default")]
    pub media_type: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ArtworkFile {
    #[serde(deserialize_with = "de_null_default")]
    pub href: String,
    #[serde(deserialize_with = "de_null_default")]
    pub meta: ArtworkFileMeta,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ArtworkFileMeta {
    #[serde(deserialize_with = "de_null_default")]
    pub height: i64,
    #[serde(deserialize_with = "de_null_default")]
    pub width: i64,
}

fn files_at_least_ref(files: &[ArtworkFile], size: i64) -> Option<&ArtworkFile> {
    if files.is_empty() {
        return None;
    }
    let has_square = files.iter().any(|f| f.meta.height == f.meta.width);
    let key = |f: &ArtworkFile| {
        let (h, w) = (f.meta.height, f.meta.width);
        (h.min(w), h.max(w), h, w)
    };
    let mut smallest_enough: Option<&ArtworkFile> = None;
    let mut largest: Option<&ArtworkFile> = None;
    for f in files {
        if has_square && f.meta.height != f.meta.width {
            continue;
        }
        let k = key(f);
        if k.0 >= size && smallest_enough.is_none_or(|best| k < key(best)) {
            smallest_enough = Some(f);
        }
        if largest.is_none_or(|best| k >= key(best)) {
            largest = Some(f);
        }
    }
    smallest_enough.or(largest)
}

/// Selects the smallest square artwork at least `size`, or the largest available.
pub fn files_at_least(files: &[ArtworkFile], size: i64) -> Option<ArtworkFile> {
    files_at_least_ref(files, size).cloned()
}

#[derive(Debug, Clone, Default)]
pub struct Artworks(pub Vec<ArtworkData>);

impl Artworks {
    pub fn at_least(&self, size: i64, media_type: &str) -> String {
        for a in &self.0 {
            if a.attributes.media_type == media_type
                && let Some(f) = files_at_least_ref(&a.attributes.files, size)
            {
                return f.href.clone();
            }
        }
        String::new()
    }
}

// ---------- genres ----------

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct GenreData {
    #[serde(deserialize_with = "de_null_default")]
    pub attributes: GenreAttributes,
    #[serde(deserialize_with = "de_null_default")]
    pub id: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GenreAttributes {
    #[serde(deserialize_with = "de_null_default")]
    pub genre_name: String,
}

// ---------- lyrics ----------

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct LyricsData {
    #[serde(deserialize_with = "de_null_default")]
    pub attributes: LyricsAttributes,
    #[serde(deserialize_with = "de_null_default")]
    pub id: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LyricsAttributes {
    #[serde(deserialize_with = "de_null_default")]
    pub direction: String,
    #[serde(deserialize_with = "de_null_default")]
    pub lrc_text: String,
    #[serde(deserialize_with = "de_null_default")]
    pub provider: LyricsProvider,
    #[serde(deserialize_with = "de_null_default")]
    pub technical_status: String,
    #[serde(deserialize_with = "de_null_default")]
    pub text: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LyricsProvider {
    #[serde(deserialize_with = "de_null_default")]
    pub common_track_id: String,
    #[serde(deserialize_with = "de_null_default")]
    pub lyrics_id: String,
    #[serde(deserialize_with = "de_null_default")]
    pub name: String,
    #[serde(deserialize_with = "de_null_default")]
    pub source: String,
}

// ---------- playlists ----------

pub type Playlist = Response<PlaylistData>;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PlaylistData {
    #[serde(deserialize_with = "de_null_default")]
    pub attributes: PlaylistAttributes,
    #[serde(deserialize_with = "de_null_default")]
    pub id: String,
    #[serde(deserialize_with = "de_null_default")]
    pub relationships: PlaylistRelationships,
    #[serde(rename = "type", deserialize_with = "de_null_default")]
    pub type_: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PlaylistAttributes {
    #[serde(deserialize_with = "de_null_default")]
    pub access_type: String,
    #[serde(deserialize_with = "de_null_default")]
    pub bounded: bool,
    #[serde(deserialize_with = "de_datetime")]
    pub created_at: Option<DateTime>,
    #[serde(deserialize_with = "de_null_default")]
    pub description: String,
    #[serde(deserialize_with = "de_opt_iso_duration")]
    pub duration: Option<Duration>,
    #[serde(deserialize_with = "de_null_default")]
    pub external_links: Vec<ExternalLink>,
    #[serde(deserialize_with = "de_datetime")]
    pub last_modified_at: Option<DateTime>,
    #[serde(deserialize_with = "de_null_default")]
    pub name: String,
    #[serde(deserialize_with = "de_null_default")]
    pub number_of_followers: i64,
    #[serde(deserialize_with = "de_null_default")]
    pub number_of_items: i64,
    #[serde(deserialize_with = "de_null_default")]
    pub playlist_type: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PlaylistRelationships {
    #[serde(deserialize_with = "de_null_default")]
    pub cover_art: Relationships,
    #[serde(deserialize_with = "de_null_default")]
    pub items: Relationships,
    #[serde(deserialize_with = "de_null_default")]
    pub owner_profiles: Relationships,
    #[serde(deserialize_with = "de_null_default")]
    pub owners: Relationships,
}

// ---------- search ----------

pub type SearchResult = Response<Vec<SearchResultData>>;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SearchResultData {
    #[serde(deserialize_with = "de_null_default")]
    pub attributes: SearchResultAttributes,
    #[serde(deserialize_with = "de_null_default")]
    pub id: String,
    #[serde(deserialize_with = "de_null_default")]
    pub relationships: SearchResultRelationships,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SearchResultAttributes {
    #[serde(deserialize_with = "de_null_default")]
    pub did_you_mean: String,
    #[serde(deserialize_with = "de_null_default")]
    pub query: String,
    #[serde(deserialize_with = "de_null_default")]
    pub tracking_id: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SearchResultRelationships {
    #[serde(deserialize_with = "de_null_default")]
    pub albums: Relationships,
    #[serde(deserialize_with = "de_null_default")]
    pub artists: Relationships,
    #[serde(deserialize_with = "de_null_default")]
    pub playlists: Relationships,
    #[serde(deserialize_with = "de_null_default")]
    pub top_hits: Relationships,
    #[serde(deserialize_with = "de_null_default")]
    pub tracks: Relationships,
    #[serde(deserialize_with = "de_null_default")]
    pub videos: Relationships,
}

/// Single-object variant (the Go struct decodes `data` either as object or array depending on endpoint).
pub type SearchResultSingle = Response<SearchResultData>;

pub fn first_search_result(r: SearchResult) -> SearchResultSingle {
    Response { data: r.data.into_iter().next().unwrap_or_default(), included: r.included, links: r.links }
}

// ---------- tracks ----------

pub type Track = Response<TrackData>;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct TrackData {
    #[serde(deserialize_with = "de_null_default")]
    pub attributes: TrackAttributes,
    #[serde(deserialize_with = "de_null_default")]
    pub id: String,
    #[serde(deserialize_with = "de_null_default")]
    pub relationships: TrackRelationships,
    #[serde(rename = "type", deserialize_with = "de_null_default")]
    pub type_: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TrackAttributes {
    #[serde(deserialize_with = "de_null_default")]
    pub access_type: String,
    #[serde(deserialize_with = "de_null_default")]
    pub ai: bool,
    #[serde(deserialize_with = "de_null_default")]
    pub availability: Vec<String>,
    #[serde(deserialize_with = "de_null_default")]
    pub bpm: f64,
    #[serde(deserialize_with = "de_iso_duration")]
    pub duration: Duration,
    #[serde(deserialize_with = "de_null_default")]
    pub explicit: bool,
    #[serde(deserialize_with = "de_null_default")]
    pub external_links: Vec<ExternalLink>,
    #[serde(deserialize_with = "de_null_default")]
    pub isrc: String,
    #[serde(deserialize_with = "de_null_default")]
    pub key: String,
    #[serde(deserialize_with = "de_null_default")]
    pub key_scale: String,
    #[serde(deserialize_with = "de_null_default")]
    pub popularity: f64,
    #[serde(deserialize_with = "de_null_default")]
    pub spotlighted: bool,
    #[serde(deserialize_with = "de_null_default")]
    pub title: String,
    #[serde(deserialize_with = "de_null_default")]
    pub version: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TrackRelationships {
    #[serde(deserialize_with = "de_null_default")]
    pub albums: Relationships,
    #[serde(deserialize_with = "de_null_default")]
    pub artists: Relationships,
    #[serde(deserialize_with = "de_null_default")]
    pub genres: Relationships,
    #[serde(deserialize_with = "de_null_default")]
    pub lyrics: Relationships,
    #[serde(deserialize_with = "de_null_default")]
    pub radio: Relationships,
    #[serde(deserialize_with = "de_null_default")]
    pub similar_tracks: Relationships,
}

// ---------- track manifests ----------

pub type TrackManifest = Response<TrackManifestData>;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct TrackManifestData {
    #[serde(deserialize_with = "de_null_default")]
    pub attributes: TrackManifestAttributes,
    #[serde(deserialize_with = "de_null_default")]
    pub id: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TrackManifestAttributes {
    pub album_audio_normalization_data: Option<AudioNormalizationData>,
    #[serde(deserialize_with = "de_null_default")]
    pub formats: Vec<String>,
    #[serde(deserialize_with = "de_null_default")]
    pub hash: String,
    #[serde(deserialize_with = "de_null_default")]
    pub preview_reason: String,
    pub track_audio_normalization_data: Option<AudioNormalizationData>,
    #[serde(deserialize_with = "de_null_default")]
    pub track_presentation: String,
    #[serde(deserialize_with = "de_null_default")]
    pub uri: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AudioNormalizationData {
    #[serde(deserialize_with = "de_null_default")]
    pub peak_amplitude: f32,
    #[serde(deserialize_with = "de_null_default")]
    pub replay_gain: f32,
}

pub const MANIFEST_FORMAT_HEAACV1: &str = "HEAACV1";
pub const MANIFEST_FORMAT_AACLC: &str = "AACLC";
pub const MANIFEST_FORMAT_FLAC: &str = "FLAC";
pub const MANIFEST_FORMAT_FLAC_HIRES: &str = "FLAC_HIRES";
pub const MANIFEST_FORMAT_EAC3_JOC: &str = "EAC3_JOC";

// ---------- user collections ----------




pub const TRACK_AVAILABILITY_STREAM: &str = "STREAM";

pub fn quality_from_formats(formats: &[String]) -> crate::model::TrackQuality {
    use crate::model::TrackQuality;
    let has = |f: &str| formats.iter().any(|x| x == f);
    if has(MANIFEST_FORMAT_FLAC_HIRES) {
        TrackQuality::HighResLossless
    } else if has(MANIFEST_FORMAT_FLAC) {
        TrackQuality::Lossless
    } else if has(MANIFEST_FORMAT_AACLC) {
        TrackQuality::High
    } else {
        TrackQuality::Lossy
    }
}

/// Whether `formats` are a Dolby Atmos mix.
pub fn is_atmos(formats: &[String]) -> bool {
    formats.iter().any(|f| f == MANIFEST_FORMAT_EAC3_JOC)
}

pub fn manifest_formats(request: crate::model::StreamRequest) -> Vec<&'static str> {
    use crate::model::TrackQuality;
    let mut formats = match request.quality {
        TrackQuality::HighResLossless => vec![MANIFEST_FORMAT_HEAACV1, MANIFEST_FORMAT_AACLC, MANIFEST_FORMAT_FLAC, MANIFEST_FORMAT_FLAC_HIRES],
        TrackQuality::Lossless => vec![MANIFEST_FORMAT_HEAACV1, MANIFEST_FORMAT_AACLC, MANIFEST_FORMAT_FLAC],
        TrackQuality::High => vec![MANIFEST_FORMAT_HEAACV1, MANIFEST_FORMAT_AACLC],
        TrackQuality::Lossy => vec![MANIFEST_FORMAT_HEAACV1],
    };
    if request.atmos {
        formats.push(MANIFEST_FORMAT_EAC3_JOC);
    }
    formats
}
pub const MANIFEST_TYPE_MPEG_DASH: &str = "MPEG_DASH";
pub const MANIFEST_TYPE_HLS: &str = "HLS";

#[cfg(test)]
mod tests {
    #[test]
    fn search_result_data_is_an_array() {
        let j = r#"{"data":[{"id":"abc","type":"searchResults","relationships":{"topHits":{"data":[{"id":"1","type":"artists"}]}}}],"included":[{"id":"1","type":"artists","attributes":{"name":"Franz Ferdinand"}}]}"#;
        let r = super::first_search_result(serde_json::from_str(j).unwrap());
        assert_eq!(r.data.id, "abc");
        assert_eq!(r.included.artists(&r.data.relationships.top_hits.data).len(), 1);
    }

    #[test]
    fn mixed_search_hits_can_share_an_id() {
        let json = r#"{"data":[{"id":"42","type":"tracks"},{"id":"42","type":"albums"}],
            "included":[{"id":"42","type":"tracks"},{"id":"42","type":"albums"}]}"#;
        let response: super::Relationships = serde_json::from_str(json).unwrap();
        assert_eq!(response.included.tracks(&response.data).len(), 1);
        assert_eq!(response.included.albums(&response.data).len(), 1);
    }

    #[test]
    fn direct_json_decode_tolerates_null_fields_and_indexes_relationships() {
        let j = r#"{
            "data": [{"id": "1", "type": "tracks", "meta": null}],
            "included": [
                {"id": "1", "type": "tracks", "attributes": {"title": "Song", "version": null, "key": null, "bpm": null, "explicit": null, "availability": null, "duration": "PT3M10S"}, "relationships": {"albums": {"data": [{"id": "2", "type": "albums"}]}, "artists": null}},
                {"id": "2", "type": "albums", "attributes": {"title": "Alb", "numberOfItems": null, "releaseDate": null}, "relationships": {"coverArt": {"data": [{"id": "3", "type": "artworks"}]}}},
                {"id": "3", "type": "artworks", "attributes": {"mediaType": "IMAGE", "files": [{"href": "u320", "meta": {"width": 320, "height": 320}}, {"href": "u80", "meta": {"width": 80, "height": 80}}]}}
            ],
            "links": {"self": null, "next": null, "meta": {"nextCursor": null}}
        }"#;
        let r: Relationships = serde_json::from_slice(j.as_bytes()).expect("direct decode");
        assert_eq!(r.included.len(), 3);
        let tracks = r.included.tracks(&r.data);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].data.attributes.title, "Song");
        assert_eq!(tracks[0].data.attributes.version, "");
        let albums = tracks[0].included.albums(&tracks[0].data.relationships.albums.data);
        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0].included.plain_artworks(&albums[0].data.relationships.cover_art.data).at_least(200, ARTWORK_MEDIA_TYPE_IMAGE), "u320");
        // Empty type filter / empty relationship type still resolves via index or fallback.
        let by_id_only = r.included.from_relationships(&[Relationship { id: "2".into(), meta: None, type_: String::new() }], "");
        assert_eq!(by_id_only.len(), 1);
        assert_eq!(by_id_only[0].type_, OBJECT_TYPE_ALBUMS);
    }

    #[test]
    fn null_fields_do_not_drop_objects() {
        let j = r#"{"data":[{"id":"1","type":"tracks"}],"included":[{"id":"1","type":"tracks","attributes":{"title":"Take Me Out","version":null,"key":null,"duration":"PT3M57S"}}]}"#;
        for r in [super::from_slice_lenient::<super::Relationships>(j.as_bytes()), serde_json::from_str(j)] {
            let r = r.unwrap();
            let t = r.included.tracks(&r.data);
            assert_eq!(t.len(), 1);
            assert_eq!(t[0].data.attributes.title, "Take Me Out");
        }
    }

    use super::*;

    #[test]
    fn iso_duration() {
        assert_eq!(parse_iso8601_duration("PT3M25S"), Some(Duration::from_secs(205)));
        assert_eq!(parse_iso8601_duration("PT1H"), Some(Duration::from_hours(1)));
        assert_eq!(parse_iso8601_duration("P1DT1S"), Some(Duration::from_secs(86401)));
        assert_eq!(parse_iso8601_duration("PT99999999999999999999S"), None);
        assert_eq!(parse_iso8601_duration("P999999999999999Y"), None);
    }

    #[test]
    fn included_merge() {
        let json = r#"{"data":[],"included":[
            {"id":"1","type":"tracks","attributes":{"title":"a"}},
            {"id":"1","type":"tracks","relationships":{"albums":{"data":[{"id":"9","type":"albums"}]}}}
        ]}"#;
        let r: Relationships = serde_json::from_str(json).unwrap();
        assert_eq!(r.included.len(), 1);
        let t = r.included.tracks(&[Relationship { id: "1".into(), meta: None, type_: "tracks".into() }]);
        assert_eq!(t[0].data.attributes.title, "a");
        assert_eq!(t[0].data.relationships.albums.data[0].id, "9");
    }

    #[test]
    fn included_merge_ignores_null_attributes() {
        let json = r#"{"data":[],"included":[
            {"id":"1","type":"tracks","attributes":{"title":"Keep Me"}},
            {"id":"1","type":"tracks","attributes":null,"relationships":{"albums":{"data":[{"id":"9","type":"albums"}]}}}
        ]}"#;
        let r: Relationships = serde_json::from_str(json).expect("decode");
        assert_eq!(r.included.len(), 1);
        let t = r.included.tracks(&[Relationship { id: "1".into(), meta: None, type_: "tracks".into() }]);
        assert_eq!(t[0].data.attributes.title, "Keep Me");
        assert_eq!(t[0].data.relationships.albums.data[0].id, "9");
    }

    #[test]
    fn artwork_selection() {
        let f = |w, h, s: &str| ArtworkFile { href: s.into(), meta: ArtworkFileMeta { width: w, height: h } };
        let files = vec![f(1280, 1280, "big"), f(80, 80, "small"), f(320, 320, "mid"), f(100, 50, "rect")];
        assert_eq!(files_at_least(&files, 200).unwrap().href, "mid");
        assert_eq!(files_at_least(&files, 0).unwrap().href, "small");
        assert_eq!(files_at_least(&files, 5000).unwrap().href, "big");
        assert_eq!(files_at_least(&files, i64::MAX).unwrap().href, "big");

        let capped = vec![f(80, 80, "80"), f(320, 320, "320"), f(1080, 1080, "1080")];
        assert_eq!(files_at_least(&capped, 1280).expect("capped").href, "1080");

        let zero_sized = vec![f(0, 0, "zero")];
        assert_eq!(files_at_least(&zero_sized, i64::MAX).expect("zero").href, "zero");

        let rect = vec![
            f(2000, 100, "2000x100"),
            f(100, 2000, "100x2000"),
            f(500, 1500, "500x1500"),
            f(1000, 900, "1000x900"),
        ];
        assert_eq!(files_at_least(&rect, 400).expect("rect mid").href, "500x1500");
        assert_eq!(files_at_least(&rect, 1280).expect("rect fallback").href, "1000x900");
    }
}


#[cfg(test)]
mod collection_tests {
    use super::*;

    const TRACKS: &str = r#"{"data":[{"id":"1","type":"tracks","meta":{"addedAt":"2026-10-31T11:40:28.832Z"}}],
      "included":[
        {"id":"1","type":"tracks","attributes":{"title":"Song","version":null,"isrc":"X","duration":"PT3M13S",
          "copyright":{"text":"(p)"},"explicit":false,"key":"Ab","keyScale":"MINOR","bpm":94.0,"popularity":0.8,
          "accessType":"PUBLIC","availability":["STREAM"],"mediaTags":["LOSSLESS"],"toneTags":[],
          "externalLinks":[{"href":"https://tidal.com/browse/track/1","meta":{"type":"TIDAL_SHARING"}}],
          "spotlighted":false,"createdAt":"2019-01-17T05:05:30Z"},
         "relationships":{"albums":{"data":[{"id":"2","type":"albums"}],"links":{"self":"/x"}},
                          "artists":{"data":[{"id":"3","type":"artists"}],"links":{"self":"/x"}}}},
        {"id":"2","type":"albums","attributes":{"title":"Album","duration":"PT3M13S","releaseDate":"2019-01-23",
          "copyright":{"text":"(c)"},"type":"SINGLE","albumType":"SINGLE"},
         "relationships":{"coverArt":{"data":[{"id":"a","type":"artworks"}],"links":{"self":"/x"}}}},
        {"id":"3","type":"artists","attributes":{"name":"Artist"}}],
      "links":{"self":"/s","next":"/s?page%5Bcursor%5D=20","meta":{"nextCursor":"20"}}}"#;

    #[test]
    fn user_collection_tracks_parse() {
        let r: Relationships = from_slice_lenient(TRACKS.as_bytes()).unwrap();
        assert_eq!(r.links.meta.and_then(|m| m.next_cursor).as_deref(), Some("20"));
        let t = r.included.tracks(&r.data);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].data.attributes.title, "Song");
        assert_eq!(t[0].data.attributes.duration.as_secs(), 193);
        let albums = t[0].included.albums(&t[0].data.relationships.albums.data);
        assert_eq!(albums[0].data.attributes.title, "Album");
    }

    #[test]
    fn empty_user_collection_parses() {
        let r: Relationships = from_slice_lenient(br#"{"data":[],"links":{"self":"/s"}}"#).unwrap();
        assert!(r.data.is_empty() && r.included.albums(&r.data).is_empty());
    }
}
