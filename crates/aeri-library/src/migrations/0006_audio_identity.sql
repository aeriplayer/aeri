-- What a file's audio is known by, to find a moved file again. NULL until the file has been read
-- for it, which the next scan of its folder does; empty when the file has no audio.
ALTER TABLE track ADD COLUMN audio BLOB;

CREATE INDEX track_audio ON track (audio);
