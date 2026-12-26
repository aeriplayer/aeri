-- 1 once the user has asked not to be told that this track's file may have moved. Cleared when
-- the file is found again.
ALTER TABLE track ADD COLUMN dismissed INTEGER NOT NULL DEFAULT 0;
