-- A FLAC with an ID3v2 tag in front was read as that tag, not as its own comments.
UPDATE track SET mtime_ns = -1 WHERE codec = 'flac';
