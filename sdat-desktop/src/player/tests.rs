use super::*;

#[test]
fn a_finished_lookup_does_not_cancel_another_pending_lookup() {
    let first = PendingStart::register(StartKind::TrackLookup);
    drop(PendingStart::register(StartKind::TrackLookup));
    assert!(PendingStart::any_expected(false));
    stop();
    assert!(!PendingStart::any_expected(false));
    drop(first);
}

#[test]
fn a_handoff_can_retry_its_stream_until_the_user_pauses() {
    let pending = PendingStart::register(StartKind::Handoff);
    fire_uncounted(Trigger::PlayTrack(Track::default(), true));
    assert!(PendingStart::any_expected(true));
    assert!(!PendingStart::any_expected(false));
    pause();
    assert!(!PendingStart::any_expected(true));
    drop(pending);
}

#[test]
fn pausing_cancels_automatic_starts_without_cancelling_the_page_fetch() {
    let revision = PLAYBACK_REVISION.get();
    WAITING.set(true);
    AUTOPLAY_PENDING.set(true);
    FEEDING.set(true);

    pause();

    assert!(!WAITING.get());
    assert!(!AUTOPLAY_PENDING.get());
    assert_ne!(PLAYBACK_REVISION.get(), revision);
    assert!(FEEDING.get());
    FEEDING.set(false);
}

fn track(id: &str, item: Option<&str>) -> Track {
    let mut track = Track::default();
    track.info.id = id.into();
    track.info.streamable = true;
    track.playlist_item_id = item.map(str::to_owned);
    track
}

#[test]
fn clicking_prepared_user_queue_head_preserves_its_base_occurrence() {
    base_queue().set(vec![track("A", Some("prepared")), track("A", Some("later")), track("B", None)]);
    let prepared = base_queue().take_for_gapless().unwrap();
    user_queue().prepend(prepared);
    skip_through_queue(QueueKind::User, 0);
    set_shuffle(true, "A");
    base_queue().entries().with(|tracks| {
        assert_eq!(tracks.len(), 2);
        assert!(tracks.iter().any(|t| t.playlist_item_id.as_deref() == Some("later")));
        assert!(!tracks.iter().any(|t| t.playlist_item_id.as_deref() == Some("prepared")));
    });
}

#[test]
fn consuming_another_user_track_preserves_the_moved_gapless_entry() {
    base_queue().set(vec![track("A", Some("prepared")), track("B", None)]);
    let prepared = base_queue().take_for_gapless().unwrap();
    user_queue().prepend(prepared);
    user_queue().append(track("A", None));
    user_queue_moved(0, 1);
    assert!(pop_user_queue().unwrap().playlist_item_id.is_none());
    set_shuffle(true, "A");
    base_queue().entries().with(|tracks| {
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id(), "B");
    });
}

#[test]
fn transferring_between_queues_preserves_duplicate_occurrences_on_shuffle_and_repeat() {
    let q = base_queue();
    q.set(vec![track("A", Some("first")), track("B", None), track("A", Some("second"))]);

    move_between_queues(QueueKind::Base, 0, 0).unwrap();
    set_shuffle(true, "");
    assert_eq!(q.entries().with(Vec::len), 2);
    assert!(q.entries().with(|rows| rows.iter().all(|t| t.playlist_item_id.as_deref() != Some("first"))));

    let second = q.entries().with(|rows| rows.iter().position(|t| t.playlist_item_id.as_deref() == Some("second"))).unwrap();
    move_between_queues(QueueKind::User, 0, second).unwrap();
    assert!(user_queue().is_empty());
    q.entries().with(|rows| {
        assert_eq!(rows[second].playlist_item_id.as_deref(), Some("first"));
        assert_eq!(rows[second + 1].playlist_item_id.as_deref(), Some("second"));
    });

    q.rewind();
    q.entries().with(|rows| {
        let occurrences: Vec<_> = rows.iter().filter_map(|t| t.playlist_item_id.as_deref()).collect();
        assert_eq!(occurrences, ["first", "second"]);
    });
}

#[test]
fn removing_a_transferred_song_keeps_it_out_of_shuffle_and_repeat() {
    let q = base_queue();
    q.set(vec![track("A", Some("first")), track("B", None), track("A", Some("second"))]);
    move_between_queues(QueueKind::Base, 0, 0).unwrap();
    remove_from_user_queue(0).unwrap();

    set_shuffle(true, "");
    assert_eq!(q.entries().with(Vec::len), 2);
    assert!(q.entries().with(|rows| rows.iter().any(|t| t.playlist_item_id.as_deref() == Some("second"))));

    q.rewind();
    q.entries().with(|rows| {
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].playlist_item_id.as_deref(), Some("second"));
    });
}

#[test]
fn previous_then_next_preserves_the_requeued_tracks_occurrence() {
    let q = base_queue();
    q.set(vec![track("A", None), track("B", Some("first")), track("C", None), track("B", Some("later"))]);
    let a = q.pop().unwrap();
    history().prepend(HistoryEntry { occurrence: q.current_occurrence(&a), track: a });
    let b = q.pop().unwrap();
    history().prepend(HistoryEntry { occurrence: q.current_occurrence(&b), track: b.clone() });
    track_changed().set(Some(statemachine::TrackChangedEvent { track: b, skip_history: false }));
    playback_state_changed().set(PlaybackState { status: PlaybackStatus::Playing, ..Default::default() });
    user_queue().prepend(q.take_for_gapless().unwrap());

    previous_now();
    set_shuffle(true, "A");
    assert!(q.entries().with(|v| v.len() == 1 && v[0].playlist_item_id.as_deref() == Some("later")));
    assert_eq!(pop_user_queue().unwrap().playlist_item_id.as_deref(), Some("first"));
    set_shuffle(true, "B");
    q.entries().with(|v| {
        assert_eq!(v.len(), 2);
        assert!(v.iter().any(|t| t.playlist_item_id.as_deref() == Some("later")));
        assert!(v.iter().any(|t| t.id() == "A"));
    });
    track_changed().set(None);
    playback_state_changed().set(PlaybackState::default());
}

#[test]
fn repeat_queue_stops_after_wrapping_an_unplayable_list() {
    set_repeat_mode(RepeatMode::Queue);
    let mut unavailable = track("A", None);
    unavailable.info.streamable = false;
    base_queue().set(vec![unavailable]);
    assert!(next_track(false).0.is_none());
    set_repeat_mode(RepeatMode::None);
}

#[test]
fn repeat_queue_wraps_a_standalone_track() {
    set_repeat_mode(RepeatMode::Queue);
    play_track(track("A", None));
    assert!(base_queue().is_empty());
    let wrapped = peek_gapless().unwrap();
    assert_eq!(wrapped.track.id(), "A");
    assert_eq!(wrapped.source, GaplessSource::BaseQueue { rewound: true });
    assert_eq!(next_track(false).0.as_ref().map(Track::id), Some("A"));
    assert!(base_queue().is_empty());
    set_repeat_mode(RepeatMode::None);
}

#[test]
fn starting_a_list_under_repeat_one_plays_its_selected_track() -> Result<()> {
    set_repeat_mode(RepeatMode::Track);
    set_shuffle(true, "");
    let tracks = vec![track("A", None), track("B", None)];
    let started = play_tracks(tracks, ListStart::Selected(1))?;
    assert_eq!(started.id(), "B");
    assert!(shuffle_state_changed().get());
    assert_eq!(repeat_mode_changed().get(), RepeatMode::Track);
    set_repeat_mode(RepeatMode::None);
    Ok(())
}

#[test]
fn reordered_playlist_starts_the_clicked_track() {
    let clicked = track("B", Some("b"));
    let fresh = [track("C", Some("c")), track("A", Some("a")), clicked.clone()];
    let started = playlist_start(&fresh, &clicked, 1).and_then(|index| fresh.get(index));
    assert_eq!(started.map(Track::id), Some("B"));
}

#[test]
fn clicking_playlist_row_replaces_the_pending_queue() -> Result<()> {
    let info = PlaylistInfo::default();
    let clicked = track("B", Some("b"));
    let tracks = vec![track("A", Some("a")), clicked.clone(), track("C", Some("c")), track("B", Some("later"))];
    user_queue().append(track("queued", None));

    assert!(glib::MainContext::new().block_on(play_playlist_selection(info, tracks, &clicked, 0))?);
    assert!(user_queue().is_empty());
    base_queue().entries().with(|tracks| {
        let items: Vec<_> = tracks.iter().map(|track| track.playlist_item_id.as_deref()).collect();
        assert_eq!(items, [Some("c"), Some("later")]);
    });
    Ok(())
}

#[test]
fn clicking_playlist_row_keeps_shuffle_and_selects_the_exact_occurrence() -> Result<()> {
    set_shuffle(true, "");
    let first = track("A", Some("first"));
    let clicked = track("A", Some("clicked"));
    let tracks = vec![first, track("B", None), clicked.clone(), track("C", None)];

    assert!(glib::MainContext::new().block_on(play_playlist_selection(PlaylistInfo::default(), tracks, &clicked, 0))?);
    assert!(shuffle_state_changed().get());
    assert!(base_queue().is_shuffled());
    set_shuffle(false, clicked.id());
    base_queue().entries().with(|tracks| {
        assert_eq!(tracks.iter().map(Track::id).collect::<Vec<_>>(), ["A", "B", "C"]);
        assert_eq!(tracks[0].playlist_item_id.as_deref(), Some("first"));
    });
    Ok(())
}

#[test]
fn clicking_a_paginated_row_keeps_shuffle_for_late_pages() {
    set_shuffle(true, "");
    let clicked = track("C", None);
    let first_page = vec![track("A", None), track("B", None), clicked.clone()];
    let generation = play_list_from(PlaybackSource::MyTracks, first_page, &clicked, 2).unwrap();
    assert!(base_queue().is_shuffled());
    assert!(base_queue().current_occurrence(&clicked).is_some());
    let next_page = vec![track("D", None), track("E", None)];
    assert!(extend_list(generation, next_page, false));

    set_shuffle(false, clicked.id());
    base_queue().entries().with(|tracks| {
        assert_eq!(tracks.iter().map(Track::id).collect::<Vec<_>>(), ["A", "B", "D", "E"]);
    });
    base_queue().rewind();
    base_queue().entries().with(|tracks| {
        assert_eq!(tracks.iter().map(Track::id).collect::<Vec<_>>(), ["A", "B", "C", "D", "E"]);
    });
}

#[test]
fn reordered_playlist_keeps_the_selected_occurrence() {
    let clicked = track("B", Some("b2"));
    let fresh = [clicked.clone(), track("B", Some("b1"))];
    let started = playlist_start(&fresh, &clicked, 1).and_then(|index| fresh.get(index));
    assert_eq!(started.and_then(|track| track.playlist_item_id.as_deref()), Some("b2"));
}

#[test]
fn removed_occurrence_does_not_start_playback() {
    let clicked = track("B", Some("b2"));
    let fresh = [track("B", Some("b1")), track("C", Some("c"))];
    assert_eq!(playlist_start(&fresh, &clicked, 1), None);
}

#[test]
fn newly_unavailable_track_does_not_start_playback() {
    let clicked = track("B", Some("b"));
    let mut unavailable = clicked.clone();
    unavailable.info.streamable = false;
    let fresh = [unavailable, track("C", Some("c"))];
    assert_eq!(playlist_start(&fresh, &clicked, 0), None);
}

#[test]
fn rows_without_occurrence_ids_match_by_track() {
    let clicked = track("B", None);
    let fresh = [clicked.clone(), track("C", None), clicked.clone()];
    assert_eq!(playlist_start(&fresh, &clicked, 2), Some(2));
    assert_eq!(playlist_start(&fresh, &clicked, 1), None);
    assert_eq!(playlist_start(&fresh[..2], &clicked, 1), Some(0));
    assert_eq!(playlist_start(&fresh, &track("A", None), 1), None);
}

#[test]
fn previous_now_under_repeat_track_does_not_duplicate_queue_or_history() {
    clear_queues();
    while history().pop().is_some() {}
    set_repeat_mode(RepeatMode::None);

    let a = track("A", None);
    let b = track("B", None);
    history().prepend(HistoryEntry::from(a));
    history().prepend(HistoryEntry::from(b.clone()));
    track_changed().set(Some(statemachine::TrackChangedEvent { track: b, skip_history: false }));
    playback_state_changed().set(PlaybackState { status: PlaybackStatus::Playing, ..Default::default() });

    set_repeat_mode(RepeatMode::Track);
    previous_now();

    assert!(user_queue().is_empty(), "previous_now must not enqueue duplicates under RepeatMode::Track");
    assert_eq!(PLAY_NEXT_PINNED.with(Cell::get), 0);
    // `HistoryQueue` holds the current track (`B`) as pending until another track starts;
    // prepending `C` flushes `B` ahead of `A` so popping verifies both remained intact.
    history().prepend(HistoryEntry::from(track("C", None)));
    assert_eq!(history().pop().map(|e| e.track.id().to_string()).as_deref(), Some("B"));
    assert_eq!(history().pop().map(|e| e.track.id().to_string()).as_deref(), Some("A"));
    assert!(history().is_empty());

    set_repeat_mode(RepeatMode::None);
    track_changed().set(None);
    playback_state_changed().set(PlaybackState::default());
}

#[test]
fn seek_while_paused_updates_playback_state_position() {
    let pb = statemachine::tests::Testbin::default();
    playback_state_changed().set(PlaybackState {
        status: PlaybackStatus::Paused,
        position: Duration::from_secs(5),
        duration: Duration::from_secs(180),
        ..Default::default()
    });
    let seen = Rc::new(Cell::new(None));
    let s = Rc::clone(&seen);
    let sub = seeked().on(move |pos| {
        s.set(Some(*pos));
        CONTINUE
    });

    assert!(seek_on(&pb, Duration::from_secs(42), false));
    assert_eq!(playback_state_changed().get().position, Duration::from_secs(42));
    assert_eq!(seen.get(), Some(Duration::from_secs(42)));

    let failing = statemachine::tests::Testbin { position_should_error: true, ..Default::default() };
    seen.set(None);
    assert!(!seek_on(&failing, Duration::from_secs(90), true));
    assert_eq!(playback_state_changed().get().position, Duration::from_secs(42));
    assert_eq!(seen.get(), None);
    seeked().unsubscribe(sub);
}

#[test]
fn guest_next_track_and_eos_do_not_advance_or_autoplay() {
    clear_queues();
    set_repeat_mode(RepeatMode::Track);
    let current = track("A", None);
    base_queue().set(vec![track("B", None)]);
    user_queue().append(track("U", None));
    track_changed().set(Some(statemachine::TrackChangedEvent { track: current.clone(), skip_history: false }));
    source_changed().set(Some(PlaybackSource::Track(Box::new(current))));

    crate::live::set_test_guest(Some(true));
    assert!(next_track(true).0.is_none());
    assert!(next_track(false).0.is_none());
    assert!(peek_gapless().is_none());

    glib::MainContext::new().block_on(on_eos_stopped());
    assert!(track_changed().get().is_none());
    assert!(source_changed().get().is_none());
    assert_eq!(user_queue().entries().with(Vec::len), 1);
    assert_eq!(base_queue().entries().with(Vec::len), 1);

    crate::live::set_test_guest(None);
    set_repeat_mode(RepeatMode::None);
    clear_queues();
}

fn ps(status: PlaybackStatus, loading: bool) -> PlaybackState {
    PlaybackState { status, loading, ..PlaybackState::default() }
}

#[test]
fn seeks_once_the_track_has_loaded_paused() {
    let mut g = StartGate::default();
    // The previous track's state, before the new load starts.
    assert_eq!(g.step(&ps(PlaybackStatus::Paused, false), true), StartAt::Wait);
    assert_eq!(g.step(&ps(PlaybackStatus::Stopped, false), false), StartAt::Wait);
    assert_eq!(g.step(&ps(PlaybackStatus::Stopped, true), true), StartAt::Wait);
    assert_eq!(g.step(&ps(PlaybackStatus::Paused, false), true), StartAt::Seek);
}

#[test]
fn an_earlier_load_of_another_track_is_not_the_start() {
    let mut g = StartGate::default();
    assert_eq!(g.step(&ps(PlaybackStatus::Stopped, true), false), StartAt::Wait);
    assert_eq!(g.step(&ps(PlaybackStatus::Stopped, false), true), StartAt::Wait);
    assert_eq!(g.step(&ps(PlaybackStatus::Stopped, true), true), StartAt::Wait);
    assert_eq!(g.step(&ps(PlaybackStatus::Paused, false), true), StartAt::Seek);
}

#[test]
fn an_earlier_load_of_the_same_track_ending_waits_for_the_next() {
    let mut g = StartGate::default();
    g.step(&ps(PlaybackStatus::Stopped, true), true);
    assert_eq!(g.step(&ps(PlaybackStatus::Stopped, false), true), StartAt::Wait);
    assert_eq!(g.step(&ps(PlaybackStatus::Paused, false), true), StartAt::Wait);
    assert_eq!(g.step(&ps(PlaybackStatus::Stopped, true), true), StartAt::Wait);
    assert_eq!(g.step(&ps(PlaybackStatus::Paused, false), true), StartAt::Seek);
}

#[test]
fn gives_up_when_another_track_plays() {
    let mut g = StartGate::default();
    g.step(&ps(PlaybackStatus::Stopped, true), true);
    assert_eq!(g.step(&ps(PlaybackStatus::Playing, false), false), StartAt::GiveUp);
}

#[test]
fn a_late_page_does_not_advance_after_a_start_or_stop() {
    for trigger in [Trigger::PlayTrack(Track::default(), false), Trigger::Stop] {
        bump_list_generation();
        clear_queues();
        set_repeat_mode(RepeatMode::None);
        let generation = list_generation();
        let done = Rc::new(RefCell::new(None));
        let callback = Rc::clone(&done);
        FEEDER.with(|f| *f.borrow_mut() = Some((generation, Rc::new(move |cb| *callback.borrow_mut() = Some(cb)))));
        WAITING.with(|w| w.set(true));
        feed(true);

        fire_uncounted(trigger);
        let mut late = Track::default();
        late.info.streamable = true;
        assert!(extend_list(generation, vec![late], false));
        done.borrow_mut().take().unwrap()(false);

        assert!(!WAITING.with(Cell::get));
        assert_eq!(base_queue().entries().with(Vec::len), 1);
    }
}

#[test]
fn unloaded_rows_cover_the_rest_of_the_list() {
    assert_eq!(unloaded_count(Some(3000), 50, true), 2950);
    assert_eq!(unloaded_count(Some(10), 50, true), 0);
    // fully loaded or unknown size: no placeholders
    assert_eq!(unloaded_count(Some(3000), 50, false), 0);
    assert_eq!(unloaded_count(None, 50, true), 0);
}

#[test]
fn asks_for_more_only_near_the_end_of_the_window() {
    assert!(needs_more(0));
    assert!(needs_more(FEED_THRESHOLD));
    assert!(!needs_more(FEED_THRESHOLD + 1));
}

#[test]
fn stale_page_feeder_callback_does_not_clear_feeding_for_new_generation() {
    type DoneSlot = Rc<RefCell<Option<Rc<dyn Fn(bool)>>>>;

    bump_list_generation();
    let gen1 = list_generation();
    let stale_done: DoneSlot = Rc::new(RefCell::new(None));
    let sd = Rc::clone(&stale_done);
    FEEDER.with(|f| {
        *f.borrow_mut() = Some((
            gen1,
            Rc::new(move |done| {
                *sd.borrow_mut() = Some(done);
            }),
        ));
    });
    feed(true);
    assert!(FEEDING.with(Cell::get));

    bump_list_generation();
    let gen2 = list_generation();
    let calls = Rc::new(Cell::new(0usize));
    let active_done: DoneSlot = Rc::new(RefCell::new(None));
    let c = Rc::clone(&calls);
    let ad = Rc::clone(&active_done);
    FEEDER.with(|f| {
        *f.borrow_mut() = Some((
            gen2,
            Rc::new(move |done| {
                c.set(c.get() + 1);
                *ad.borrow_mut() = Some(done);
            }),
        ));
    });
    feed(true);
    assert_eq!(calls.get(), 1);
    assert!(FEEDING.with(Cell::get));

    // Stale gen 1 callback must not clear gen 2's FEEDING or FEEDER.
    stale_done.borrow_mut().take().unwrap()(false);
    assert!(FEEDING.with(Cell::get));
    assert!(list_pending());
    feed(true);
    assert_eq!(calls.get(), 1);

    // Gen 2's own callback clears FEEDING so another request can run.
    active_done.borrow_mut().take().unwrap()(true);
    assert!(!FEEDING.with(Cell::get));
    feed(true);
    assert_eq!(calls.get(), 2);

    bump_list_generation();
}
