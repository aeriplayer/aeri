-- An MP3 without a length header was given a length that counted the tags at its end, so read
-- every MP3 again.
UPDATE track SET mtime_ns = -1 WHERE codec = 'mp3';
