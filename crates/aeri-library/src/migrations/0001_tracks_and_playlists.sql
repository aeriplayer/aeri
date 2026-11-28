CREATE TABLE track (
    id          INTEGER PRIMARY KEY,
    path        BLOB    NOT NULL UNIQUE,
    size        INTEGER NOT NULL,
    mtime_ns    INTEGER NOT NULL,
    missing     INTEGER NOT NULL DEFAULT 0,
    duration_ns INTEGER,
    sample_rate INTEGER,
    channels    INTEGER,
    bit_depth   INTEGER,
    bitrate     INTEGER,
    codec       TEXT
) STRICT;

CREATE TABLE tag (
    track_id   INTEGER NOT NULL REFERENCES track (id) ON DELETE CASCADE,
    field      TEXT    NOT NULL,
    ordinal    INTEGER NOT NULL,
    value      TEXT    NOT NULL,
    source_key TEXT    NOT NULL,
    PRIMARY KEY (track_id, field, ordinal)
) STRICT, WITHOUT ROWID;

CREATE TABLE root (id INTEGER PRIMARY KEY, path BLOB NOT NULL UNIQUE) STRICT;

CREATE TABLE playlist (
    id       INTEGER PRIMARY KEY,
    name     TEXT    NOT NULL,
    position INTEGER NOT NULL
) STRICT;

CREATE TABLE playlist_entry (
    id          INTEGER PRIMARY KEY,
    playlist_id INTEGER NOT NULL REFERENCES playlist (id) ON DELETE CASCADE,
    position    INTEGER NOT NULL,
    track_id    INTEGER NOT NULL REFERENCES track (id)
) STRICT;

CREATE TABLE queue (
    position INTEGER PRIMARY KEY,
    entry_id INTEGER NOT NULL REFERENCES playlist_entry (id) ON DELETE CASCADE
) STRICT;
