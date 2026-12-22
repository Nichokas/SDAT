# SDAT architecture audit

Start with what a listener expects. A playlist should reach its last playable song, two copies of a song should stay distinct, and switching devices should not change what plays next. Those rules belong in Rust. The native apps should own presentation, audio devices, and background execution.

This review traced catalog reads, queue edits, playback restoration, handoff, Listen Together, and cached audio at `166024eb`. The paging failures below came from controlled responses, not a claim about their frequency on TIDAL. The other findings come from reading the implementations and their tests.

## Catalog reads

The old `service::Paginator` mixed three decisions. It interpreted TIDAL cursors, resolved rows, and retained a clone of every result. A `fixed` flag had no constructor that set it to true. The separate `api::all_pages` loop checked for cycles, but search, playlists, and collections bypassed that check.

| Input | Old result | Required result |
| --- | --- | --- |
| The final `nextCursor` is empty | The next request omits the cursor and starts over. | Keep the last rows and stop. |
| The server returns `END_REACHED` as a token | The client drops all later pages. | Send the token unchanged. |
| A continuation goes from `one` to `two` and back to `one` | The client requests a page it already accepted. | Reject the response before publishing rows. Retry at `two`. |
| A page resolves to no playable rows but has a continuation | `PagedList.loaded` on Android and `Paged.more` on iOS can stop before the next song. | Return the next visible rows or signal exhaustion. |

The new `api::Pagination` checks cursor progress once for bulk and incremental requests. Comparing only adjacent tokens misses longer cycles. Deduplicating by track ID would erase intentional playlist repeats. The cost of exact cycle detection is one stored token per continuation.

Desktop retries a rejected cursor once per load. After a second rejection, the open list pauses and shows **Try Again**. Clicking it resumes at the rejected cursor. A paused list is not complete and cannot populate the cache. Scrolling, genre filtering and refreshing cached favourites share that pause so one cannot restart another in the background.

Mobile catalog lists can read up to eight pages per call. If all eight are empty and another page exists, Retry continues at the next cursor. Radio has no Retry button. It returns one source page per call, even when empty. Autoplay can check that the queue still needs songs before reading again, and Start Radio can keep looking for a playable song. Discover keeps its place if a request fails on the way to its random starting page.

`service::PageStream` transfers ownership of each batch. Mobile list calls skip empty batches. Discover still takes one source page per turn so another source can play. Desktop album, artist, and playlist grids release each batch after building its cards. `service::Paginator` keeps history where desktop scrolling and playback read the same list at different positions. Removing that history globally would lose already fetched songs when playback catches up with scrolling.

`GenreTally` counts each new row once. Mobile no longer needs a second Rust copy of the songs to rank genres. Desktop passes only the suffix it accepted after reconciling overlapping loads. Ranking still uses track count, name, and ID. Neither the UniFFI records nor the saved data format changed.

Android used to discard the playlist pager on any initial failure. After eight unavailable pages, Retry would fetch the same eight again. `PlaylistModel` now keeps the pager when the header succeeds. The 12-second deadline limits how long the screen waits, not the read itself. Retry can join that read or take its late result exactly once. A failed header, a sort change or closing the page discards both the read and the pager.

The regression cases live in `service::playlist_tests`, `tests/filtered_search.rs`, `tests/favourite_genres.rs`, the desktop `favourites` and `pagination_tests` modules, and Android’s `PlaylistModelTest` and `AutoplayTest`.

## Queue policy is the next design decision

`DurableQueue::restore` keeps unplayed occurrences in source order. Swift `Player.setShuffle` and Kotlin `PlayQueue.setShuffle` instead restore the whole source and point at the current occurrence. For a source of A, B, C, D, start a shuffled session with C, then play B and turn shuffle off. Desktop can play A then D. Mobile offers C again then D, and A is behind the playhead. Both policies have tests or code that deliberately preserve them. A shared implementation needs an explicit product decision first.

For a new player, keep the actual listening history and the current occurrence unchanged. Turn shuffle off by sorting only the remaining source occurrences. Keep Play Next ahead of them. Repeat All starts a new pass. Represent each occurrence with its own ID, separate from the track ID. A gapless reservation holds an occurrence until the engine confirms or cancels it. A late confirmation for a replaced queue must do nothing.

Make that policy a pure Rust transition over queue state and commands. Return a revision, changed rows, and any engine action. Send IDs and changes across UniFFI rather than copying a library on each tap. Keep AVPlayer, Android audio output, and GStreamer responsible for when playback actually starts. Keep `live::HostQueue` authoritative for shared edits and `handoff::Mirror` responsible for translating local playback into remote writes. Neither remote protocol should become the personal queue.

Before switching clients, replay the same command sequences against the native queues and the proposed policy. Include duplicate songs, manual Next during Repeat One, a cancelled gapless start, a stale drag, and a restart after shuffle. Compare current occurrence, history, and upcoming order after each command. Record intentional differences before replacing any native implementation.

## Other boundaries worth keeping or changing

- **Restoration.** Both mobile clients pair queue and position files by generation. Keep that check. Their window arithmetic already differs. With 4,000 rows and index 1,000, Swift `PlaybackStore.window` selects 500 through 2,500 inclusive. Kotlin `savedWindow` stops at 2,499. Count the current row inside the 2,000 row budget and share boundary cases before changing persistence.
- **Session changes.** Desktop `next_rows` and iOS `FavouriteSongs.load` check account identity around asynchronous reads. A fresh design would bind a catalog stream to a session generation and reject stale results before a view or player receives them. Keeping a mutex around a cursor only serializes requests. It does not establish which account owns the result.
- **Offline audio.** `audio_cache::Store` knows whether the requested quality matches and whether the file is intact. A saved download is a user promise, whereas the playback cache can evict files. Share validation, but keep download lifetime and native background scheduling separate from cache eviction.
- **Listen Together.** Keep `live::drift` as a pure timing decision. The native player supplies the heard position. Correct sustained drift with a seek after settling, never by changing rate or pitch. A queue rewrite should not alter this policy.
