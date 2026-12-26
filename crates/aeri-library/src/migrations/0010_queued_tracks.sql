-- The queue, and what was playing, can be a track in no playlist, so each names an entry or a
-- track. The order's own place is stored apart from what was playing, which until now it was.
CREATE TABLE queue_new (
    position INTEGER PRIMARY KEY,
    entry_id INTEGER REFERENCES playlist_entry (id) ON DELETE CASCADE,
    track_id INTEGER REFERENCES track (id),
    CHECK ((entry_id IS NULL) <> (track_id IS NULL))
) STRICT;
INSERT INTO queue_new (position, entry_id) SELECT position, entry_id FROM queue;
DROP TABLE queue;
ALTER TABLE queue_new RENAME TO queue;

ALTER TABLE player_state ADD COLUMN current_track INTEGER REFERENCES track (id);
ALTER TABLE player_state ADD COLUMN order_entry INTEGER
    REFERENCES playlist_entry (id) ON DELETE SET NULL;
UPDATE player_state SET order_entry = current_entry;
