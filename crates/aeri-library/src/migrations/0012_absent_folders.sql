-- Whether the last scan of a library folder found it not there: gone, or empty though the library
-- knows tracks under it.
ALTER TABLE root ADD COLUMN absent INTEGER NOT NULL DEFAULT 0;
