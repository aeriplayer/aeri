-- One row for each play of a track. No ON DELETE: two tracks that join must move their plays
-- first, so that none is lost silently.
CREATE TABLE play (
    track_id INTEGER NOT NULL REFERENCES track (id),
    -- When it began: nanoseconds since 1970-01-01 00:00 UTC.
    began_ns INTEGER NOT NULL
) STRICT;

CREATE INDEX play_track ON play (track_id, began_ns);
