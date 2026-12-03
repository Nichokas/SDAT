//! The order of a playlist's tracks while the user moves them: what the page shows, and what
//! TIDAL has.

use std::collections::VecDeque;

use crate::model::Track;

/// One move to send: the occurrence `item_id` goes to just before `before`, or to the end without one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Move {
    pub track_id: String,
    pub item_id: String,
    pub before: Option<String>,
}

#[derive(Default)]
pub struct Order {
    confirmed: Vec<Track>,
    shown: Vec<Track>,
    waiting: VecDeque<Move>,
}

fn index_of(tracks: &[Track], item_id: &str) -> Option<usize> {
    tracks.iter().position(|t| t.playlist_item_id.as_deref() == Some(item_id))
}

impl Order {
    /// Starts over from the tracks TIDAL has.
    pub fn reset(&mut self, tracks: Vec<Track>) {
        self.shown.clone_from(&tracks);
        self.confirmed = tracks;
        self.waiting.clear();
    }

    pub fn shown(&self) -> &[Track] {
        &self.shown
    }

    /// Moves the row at `from` to `to`, and returns whether that is a move to send.
    ///
    /// A move can only name tracks with an item ID. So a row without one stays where it is, and a
    /// row dropped before one goes on past it, which is where TIDAL will put it.
    pub fn move_row(&mut self, from: usize, to: usize) -> bool {
        if from >= self.shown.len() || to >= self.shown.len() {
            return false;
        }
        let Some(item_id) = self.shown[from].playlist_item_id.clone() else { return false };
        let mut rows = self.shown.clone();
        let row = rows.remove(from);
        let track_id = row.id().to_owned();
        let next = rows[to..].iter().position(|t| t.playlist_item_id.is_some()).map(|skipped| to + skipped);
        let before = next.and_then(|i| rows[i].playlist_item_id.clone());
        let landing = next.unwrap_or(rows.len());
        if landing == from {
            return false;
        }
        rows.insert(landing, row);
        self.shown = rows;
        self.waiting.push_back(Move { track_id, item_id, before });
        true
    }

    /// The move to send now. It stays the first one until [`Self::sent`].
    pub fn next(&self) -> Option<&Move> {
        self.waiting.front()
    }

    /// TIDAL made the first waiting move.
    pub fn sent(&mut self) {
        let Some(made) = self.waiting.pop_front() else { return };
        let Some(from) = index_of(&self.confirmed, &made.item_id) else { return };
        let row = self.confirmed.remove(from);
        let to = made.before.and_then(|before| index_of(&self.confirmed, &before)).unwrap_or(self.confirmed.len());
        self.confirmed.insert(to, row);
    }

    /// A move failed: shows the order TIDAL has again and drops the moves made after it.
    pub fn roll_back(&mut self) {
        self.shown.clone_from(&self.confirmed);
        self.waiting.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A track named by its ID, with an item ID of its own unless the name is in brackets.
    fn row(name: &str) -> Track {
        let mut track = Track::default();
        if let Some(id) = name.strip_prefix('[').and_then(|n| n.strip_suffix(']')) {
            track.info.id = id.into();
        } else {
            let (id, item) = name.split_once('#').unwrap_or((name, "1"));
            track.info.id = id.into();
            track.playlist_item_id = Some(format!("{id}#{item}"));
        }
        track
    }

    fn order(names: &str) -> Order {
        let mut order = Order::default();
        order.reset(names.split(' ').map(row).collect());
        order
    }

    fn names(tracks: &[Track]) -> String {
        let name = |t: &Track| t.playlist_item_id.as_ref().map_or_else(|| format!("[{}]", t.id()), |item| item.strip_suffix("#1").unwrap_or(item).to_owned());
        tracks.iter().map(name).collect::<Vec<_>>().join(" ")
    }

    fn send_all(order: &mut Order) -> Vec<Move> {
        let mut sent = Vec::new();
        while let Some(m) = order.next().cloned() {
            sent.push(m);
            order.sent();
        }
        sent
    }

    fn moved(track: &str, item: &str, before: Option<&str>) -> Move {
        Move { track_id: track.into(), item_id: item.into(), before: before.map(Into::into) }
    }

    #[test]
    fn a_move_names_the_track_that_follows_where_it_lands() {
        let mut o = order("a b c d");
        assert!(o.move_row(0, 2));
        assert_eq!(names(o.shown()), "b c a d");
        assert!(o.move_row(3, 0));
        assert_eq!(names(o.shown()), "d b c a");
        assert_eq!(send_all(&mut o), [moved("a", "a#1", Some("d#1")), moved("d", "d#1", Some("b#1"))]);
    }

    #[test]
    fn a_move_to_the_last_row_goes_to_the_end() {
        let mut o = order("a b c");
        assert!(o.move_row(0, 2));
        assert_eq!(names(o.shown()), "b c a");
        assert_eq!(send_all(&mut o), [moved("a", "a#1", None)]);
    }

    #[test]
    fn dropping_a_row_where_it_was_sends_nothing() {
        let mut o = order("a b c");
        for (from, to) in [(1, 1), (2, 2), (0, 3), (3, 0)] {
            assert!(!o.move_row(from, to), "{from} to {to}");
        }
        assert_eq!(names(o.shown()), "a b c");
        assert_eq!(o.next(), None);
    }

    #[test]
    fn a_track_that_is_twice_in_the_playlist_moves_the_dragged_one() {
        let mut o = order("a#1 b a#2 c");
        assert!(o.move_row(2, 0));
        assert_eq!(names(o.shown()), "a#2 a b c");
        assert!(o.move_row(3, 1));
        assert_eq!(names(o.shown()), "a#2 c a b");
        assert_eq!(send_all(&mut o), [moved("a", "a#2", Some("a#1")), moved("c", "c#1", Some("a#1"))]);
        o.roll_back();
        assert_eq!(names(o.shown()), "a#2 c a b", "what TIDAL has once both were sent");
    }

    #[test]
    fn a_row_without_an_item_id_cannot_move() {
        let mut o = order("a [video] b");
        assert!(!o.move_row(1, 0));
        assert_eq!(names(o.shown()), "a [video] b");
        assert_eq!(o.next(), None);
    }

    #[test]
    fn a_row_dropped_before_one_without_an_item_id_goes_past_it() {
        let mut o = order("a b [video] c");
        assert!(o.move_row(0, 1));
        assert_eq!(names(o.shown()), "b [video] a c");
        assert_eq!(send_all(&mut o), [moved("a", "a#1", Some("c#1"))]);

        let mut o = order("a b [video]");
        assert!(o.move_row(0, 1));
        assert_eq!(names(o.shown()), "b [video] a");
        assert_eq!(send_all(&mut o), [moved("a", "a#1", None)]);

        let mut o = order("a [video] b c");
        assert!(!o.move_row(2, 1), "past the video is where it was");
        assert_eq!(names(o.shown()), "a [video] b c");
    }

    #[test]
    fn a_failed_move_puts_back_what_tidal_has_and_drops_the_later_ones() {
        let mut o = order("a b c d");
        assert!(o.move_row(0, 3));
        assert!(o.move_row(0, 1));
        assert!(o.move_row(3, 0));
        assert_eq!(names(o.shown()), "a c b d");
        o.sent();
        o.roll_back();
        assert_eq!(names(o.shown()), "b c d a", "only the first move reached TIDAL");
        assert_eq!(o.next(), None);
    }

    #[test]
    fn once_every_move_was_sent_tidal_has_what_the_page_shows() {
        let mut o = order("a [x] b#1 b#2 c [y] d");
        let len = o.shown().len();
        for (from, to) in (0..len).flat_map(|from| (0..len).map(move |to| (from, to))) {
            o.move_row(from, to);
            if (from + to) % 3 == 0 {
                o.sent();
            }
        }
        send_all(&mut o);
        let shown = names(o.shown());
        o.roll_back();
        assert_eq!(names(o.shown()), shown);
    }

    #[test]
    fn a_fresh_list_drops_the_waiting_moves() {
        let mut o = order("a b c");
        assert!(o.move_row(0, 2));
        o.reset(["c", "b", "a", "e"].map(row).to_vec());
        assert_eq!(names(o.shown()), "c b a e");
        assert_eq!(o.next(), None);
        o.roll_back();
        assert_eq!(names(o.shown()), "c b a e");
    }
}
