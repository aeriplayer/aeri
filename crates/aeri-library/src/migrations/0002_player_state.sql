CREATE INDEX playlist_entry_order ON playlist_entry (playlist_id, position);

CREATE TABLE player_state (
    id              INTEGER PRIMARY KEY CHECK (id = 1),
    active_playlist INTEGER REFERENCES playlist (id) ON DELETE SET NULL,
    current_entry   INTEGER REFERENCES playlist_entry (id) ON DELETE SET NULL,
    position_ns     INTEGER NOT NULL,
    playback_order  TEXT    NOT NULL,
    volume          REAL    NOT NULL,
    replay_gain     TEXT    NOT NULL
) STRICT;
