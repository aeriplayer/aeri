-- Library folders no longer overlap: one inside another goes, and its tracks are the outer one's.
-- Paths are bytes, and `/music2` is not inside `/music`: what follows the outer path is a `/`,
-- unless the outer path is `/` itself.
DELETE FROM root
WHERE EXISTS (
    SELECT 1
    FROM root AS holder
    WHERE length(root.path) > length(holder.path)
        AND substr(root.path, 1, length(holder.path)) = holder.path
        AND (holder.path = x'2F' OR substr(root.path, length(holder.path) + 1, 1) = x'2F')
);
