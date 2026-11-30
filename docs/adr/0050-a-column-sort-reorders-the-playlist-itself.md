# ADR 0050 — A column sort reorders the playlist itself

- **Status:** Accepted
- **Date:** 2026-11-29

## Context

The Phase 7 brief (D7, accepted by the owner on 2026-11-29) has a header click sort the playlist view. A playlist's order is what plays next, and the player already stores an order change as one `Edit::Reorder` ([ADR 0045](0045-an-autoplaylist-is-a-playlist-with-a-stored-query-the-player-refreshes.md)). foobar2000 sorts the playlist itself, so a user who arrives from it expects the same.

`aeri-script` sorts today through a crate-private function that `search` uses; the GUI cannot reach it, and there is no way to combine two queries without building text.

## Decision

- **Sorting a playlist reorders it,** with `Player::sort(playlist, Vec<SortKey>)`: the player sorts the entries by the keys, stably, and stores the result as one `Reorder`. A second click is the GUI sending the same keys with the direction flipped.
- **An autoplaylist refuses** with `PlayerError::ReadOnly`: its order is its query's `sort:`.
- **A selection of entries moves as one edit:** `Player::move_entries_before(playlist, entries, before)` is one `Reorder` and one published state, so a drag is one write.
- **`aeri-script` makes public what both need:** `Direction`, `SortKey { key, direction }`, `sort(&[SortKey], &[Arc<Track>]) -> Vec<usize>` (the order `search` uses today, so a sort and a `sort:` agree), and `Query::and(self, Query) -> Query`, so no frontend builds query text from strings.

## Alternatives

- **A sort that only changes the view.** The playlist would show one order and play another.
- **A stored sort on the playlist,** re-applied when entries change. It adds state and a second source of order beside the entries, and an autoplaylist already has that role.
- **The GUI sorts with its own code.** It would duplicate the folded comparison that makes `search` and `sort:` agree.

## Consequences

- **A sort loses the old order, and nothing undoes it.** The GUI must not make a sort easy to hit by accident.
- A sort of a 100,000-entry playlist is one transaction of 100,000 position updates; it is measured when the GUI sorts a large playlist.
- `aeri-script` gains public items, and `Query` a method, so the crate's public API grows; each takes the crate's 100% line floor.
- Revisit when: users want to undo a sort, or want a playlist kept sorted as entries are added.
