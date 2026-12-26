//! Reading M3U playlist text.

use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use aeri_core::{Source, Track};

use crate::playlist::Playlist;

/// What an M3U or M3U8 playlist lists.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct M3u {
    /// The files it names, in order.
    pub sources: Vec<Source>,
    /// The lines that name something aeri cannot take, in order.
    pub skipped: Vec<SkippedLine>,
}

/// A line of a playlist that names a track, and was left out.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("line {number} is {reason}: {text}")]
#[non_exhaustive]
pub struct SkippedLine {
    /// Its number in the file, counting from 1.
    pub number: usize,
    /// What it says; bytes that are not UTF-8 are replaced by `U+FFFD`.
    pub text: String,
    /// Why it was left out.
    pub reason: SkipReason,
}

/// Why a line of a playlist was left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SkipReason {
    /// It names a URL.
    #[error("a URL, which aeri cannot play")]
    Url,
    /// It is not UTF-8 text: another encoding, or a NUL, which no file name can hold.
    #[error("not UTF-8 text")]
    NotUtf8,
}

/// Reads the bytes of an M3U or M3U8 playlist.
///
/// One path per line, in UTF-8. Blank lines and `#` lines (the `#EXTM3U` header, `#EXTINF` and
/// other comments) are passed over, whatever their encoding. A line that names a URL, or that is
/// not UTF-8, is [`skipped`](M3u::skipped). A relative path is resolved against `base`, the
/// playlist's own directory; surrounding whitespace is ignored. A UTF-8 byte-order mark and CRLF
/// line endings are accepted.
///
/// This reads no files and checks nothing exists: a path that is not there is for the player to
/// report when it comes to it. It never panics, whatever the bytes.
#[must_use]
pub fn parse_m3u(bytes: &[u8], base: &Path) -> M3u {
    let mut list = M3u {
        sources: Vec::new(),
        skipped: Vec::new(),
    };
    let bytes = bytes.strip_prefix("\u{feff}".as_bytes()).unwrap_or(bytes);
    for (index, raw) in bytes.split(|&byte| byte == b'\n').enumerate() {
        let text = str::from_utf8(raw).ok().filter(|text| !text.contains('\0'));
        let reason = match text.map(str::trim) {
            Some(line) if line.is_empty() || line.starts_with('#') => continue,
            Some(line) if is_url(line) => SkipReason::Url,
            Some(line) => {
                list.sources.push(Source::File(base.join(line)));
                continue;
            }
            None if raw.trim_ascii_start().starts_with(b"#") => continue,
            None => SkipReason::NotUtf8,
        };
        list.skipped.push(SkippedLine {
            number: index + 1,
            text: String::from_utf8_lossy(raw).trim().to_owned(),
            reason,
        });
    }
    list
}

/// A playlist written as M3U8 text, and the entries that could not be.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct M3uExport {
    /// The file's text: `#EXTM3U`, then for each entry an `#EXTINF` line and its path.
    pub text: String,
    /// Entries left out, in order: a path that is not UTF-8, has a line break or a NUL in it,
    /// begins or ends with whitespace, or is empty cannot be read back from an M3U8 file.
    pub skipped: Vec<Source>,
}

/// `playlist` as M3U8 text for a file at `destination`.
///
/// A path beneath the destination's directory is written relative to it, any other absolute,
/// compared by name only: the caller resolves both to the same form first. Reads and writes no
/// files.
///
/// Each entry has an `#EXTINF` line with its length in whole seconds (`-1` when unknown) and
/// `ARTIST - TITLE`, the title alone, or the file name when it has no tags. Parsing the text with
/// [`parse_m3u`] against the destination's directory gives back the sources of the entries not
/// in [`skipped`](M3uExport::skipped).
#[must_use]
pub fn write_m3u(playlist: &Playlist, destination: &Path) -> M3uExport {
    let directory = destination.parent().unwrap_or_else(|| Path::new(""));
    let mut text = String::from("#EXTM3U\n");
    let mut skipped = Vec::new();
    for entry in playlist.entries() {
        let Source::File(path) = &entry.track.source else {
            skipped.push(entry.track.source.clone());
            continue;
        };
        let Some(line) = path_line(path, directory) else {
            skipped.push(entry.track.source.clone());
            continue;
        };
        let seconds = entry
            .track
            .properties
            .duration
            .map_or(-1, |length| i64::try_from(rounded(length)).unwrap_or(-1));
        let _ = writeln!(text, "#EXTINF:{seconds},{}", label(&entry.track, path));
        text.push_str(&line);
        text.push('\n');
    }
    M3uExport { text, skipped }
}

fn rounded(length: Duration) -> u64 {
    length
        .as_secs()
        .saturating_add(u64::from(length.subsec_millis() >= 500))
}

/// The line that names `path`, or `None` when no line can.
fn path_line(path: &Path, directory: &Path) -> Option<String> {
    let name = if directory.as_os_str().is_empty() {
        path
    } else {
        path.strip_prefix(directory).unwrap_or(path)
    }
    .to_str()?;
    if name.is_empty() || name != name.trim() || name.contains(['\n', '\r', '\0']) {
        return None;
    }
    Some(if name.starts_with('#') {
        format!("./{name}")
    } else {
        name.to_owned()
    })
}

/// What an `#EXTINF` line calls a track, on one line.
fn label(track: &Track, path: &Path) -> String {
    let shown = match (track.tags.artist(), track.tags.title()) {
        (Some(artist), Some(title)) => format!("{artist} - {title}"),
        (None, Some(title)) => title.to_owned(),
        _ => path
            .file_stem()
            .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned()),
    };
    shown.replace(['\n', '\r'], " ")
}

/// `scheme://…`, where the scheme is at least two letters, so `C://` is not mistaken for one.
fn is_url(line: &str) -> bool {
    line.split_once("://").is_some_and(|(scheme, _)| {
        scheme.len() >= 2
            && scheme
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use proptest::prelude::*;

    use super::*;

    fn read(text: &str) -> Vec<Source> {
        parse_m3u(text.as_bytes(), Path::new("/music")).sources
    }

    fn paths(text: &str) -> Vec<PathBuf> {
        read(text)
            .into_iter()
            .map(|source| match source {
                Source::File(path) => path,
                _ => panic!("the parser only makes file sources"),
            })
            .collect()
    }

    #[test]
    fn each_line_is_a_path_resolved_against_the_playlists_directory() {
        assert_eq!(
            paths("a.flac\nsub/b.mp3\n"),
            [
                PathBuf::from("/music/a.flac"),
                PathBuf::from("/music/sub/b.mp3")
            ]
        );
    }

    #[test]
    fn an_absolute_path_is_left_alone() {
        assert_eq!(
            paths("/elsewhere/a.flac"),
            [PathBuf::from("/elsewhere/a.flac")]
        );
    }

    #[test]
    fn an_empty_base_leaves_a_relative_path_relative() {
        let sources = parse_m3u(b"a.flac", Path::new("")).sources;

        assert_eq!(sources.len(), 1);
        assert!(matches!(&sources[0], Source::File(path) if path == Path::new("a.flac")));
    }

    #[test]
    fn comments_blank_lines_and_the_extended_header_are_skipped() {
        let text = "#EXTM3U\n#EXTINF:123,Artist - Title\na.flac\n\n   \n# a comment\nb.flac\n";

        assert_eq!(
            paths(text),
            [
                PathBuf::from("/music/a.flac"),
                PathBuf::from("/music/b.flac")
            ]
        );
    }

    #[test]
    fn crlf_line_endings_and_a_byte_order_mark_are_accepted() {
        assert_eq!(
            paths("\u{feff}#EXTM3U\r\na.flac\r\nb.flac\r\n"),
            [
                PathBuf::from("/music/a.flac"),
                PathBuf::from("/music/b.flac")
            ]
        );
    }

    #[test]
    fn a_byte_order_mark_only_counts_at_the_very_start() {
        assert_eq!(paths("a.flac\n\u{feff}b.flac").len(), 2);
        assert_eq!(
            paths("a.flac\n\u{feff}b.flac")[1],
            PathBuf::from("/music/\u{feff}b.flac")
        );
    }

    #[test]
    fn surrounding_whitespace_is_ignored_but_inner_spaces_are_kept() {
        assert_eq!(paths("  a b.flac \t\n"), [PathBuf::from("/music/a b.flac")]);
    }

    #[test]
    fn a_hash_after_the_first_character_is_part_of_the_name() {
        assert_eq!(
            paths("track #1.flac"),
            [PathBuf::from("/music/track #1.flac")]
        );
    }

    #[test]
    fn urls_are_skipped_because_aeri_cannot_play_them() {
        let text = "http://example.com/a.mp3\nhttps://example.com/b.mp3\nfile:///c.flac\nrtsp://x\nd.flac\n";

        assert_eq!(paths(text), [PathBuf::from("/music/d.flac")]);
    }

    #[test]
    fn a_path_that_merely_contains_a_colon_and_slashes_is_not_a_url() {
        assert_eq!(
            paths("C://music/a.flac\nweird:name//a.flac\nA/b://c.flac"),
            [
                PathBuf::from("/music/C://music/a.flac"),
                PathBuf::from("/music/weird:name//a.flac"),
                PathBuf::from("/music/A/b://c.flac"),
            ]
        );
    }

    #[test]
    fn nothing_in_nothing_out() {
        let nothing: Vec<PathBuf> = Vec::new();
        assert_eq!(paths(""), nothing);
        assert_eq!(paths("\n\r\n"), nothing);
        assert_eq!(paths("\u{feff}"), nothing);
        assert_eq!(paths("#EXTM3U\n#only comments\n"), nothing);
    }

    // ---- writing ----

    use std::os::unix::ffi::OsStrExt as _;
    use std::sync::Arc;

    use aeri_core::{FieldName, Tags};

    use crate::ids::{EntryId, PlaylistId};
    use crate::playlist::Entry;

    fn tagged(path: impl Into<PathBuf>, artist: Option<&str>, title: Option<&str>) -> Arc<Track> {
        let mut tags = Vec::new();
        if let Some(artist) = artist {
            tags.push((FieldName::from("ARTIST"), Arc::<str>::from(artist)));
        }
        if let Some(title) = title {
            tags.push((FieldName::from("TITLE"), Arc::<str>::from(title)));
        }
        Arc::new(Track {
            tags: Tags::from_iter(tags),
            ..Track::new(Source::File(path.into()))
        })
    }

    fn playlist_of(tracks: Vec<Arc<Track>>) -> Playlist {
        let mut list = Playlist::new(
            PlaylistId::from_stored(1).expect("non-zero"),
            "list".to_owned(),
        );
        for (offset, track) in tracks.into_iter().enumerate() {
            let id = EntryId::from_stored(offset as u64 + 1).expect("non-zero");
            list.insert(offset, Entry { id, track });
        }
        list
    }

    fn written(tracks: Vec<Arc<Track>>) -> M3uExport {
        write_m3u(&playlist_of(tracks), Path::new("/music/list.m3u8"))
    }

    #[test]
    fn an_empty_playlist_is_just_the_header() {
        let export = written(Vec::new());

        assert_eq!(export.text, "#EXTM3U\n");
        assert_eq!(export.skipped, Vec::<Source>::new());
    }

    #[test]
    fn each_entry_has_an_info_line_and_a_path_beneath_the_playlists_directory_is_relative() {
        let mut track = tagged("/music/sub/a.flac", Some("Artist"), Some("Title"));
        Arc::make_mut(&mut track).properties.duration = Some(Duration::from_millis(215_400));

        let export = written(vec![track, tagged("/elsewhere/b.mp3", None, Some("Solo"))]);

        assert_eq!(
            export.text,
            "#EXTM3U\n#EXTINF:215,Artist - Title\nsub/a.flac\n#EXTINF:-1,Solo\n/elsewhere/b.mp3\n"
        );
    }

    #[test]
    fn a_length_is_rounded_to_the_nearest_second() {
        let lengths = [(499, 0), (500, 1), (1_499, 1), (1_500, 2)];

        for (millis, seconds) in lengths {
            let mut track = tagged("/music/a.flac", None, None);
            Arc::make_mut(&mut track).properties.duration = Some(Duration::from_millis(millis));
            let export = written(vec![track]);
            assert!(
                export.text.contains(&format!("#EXTINF:{seconds},")),
                "{millis} ms gave {}",
                export.text
            );
        }
    }

    #[test]
    fn a_length_too_long_to_write_is_written_as_unknown() {
        let mut track = tagged("/music/a.flac", None, None);
        Arc::make_mut(&mut track).properties.duration = Some(Duration::MAX);

        let export = written(vec![track]);

        assert!(export.text.contains("#EXTINF:-1,"), "{}", export.text);
    }

    #[test]
    fn an_entry_with_no_tags_is_called_by_its_file_name() {
        let export = written(vec![tagged("/music/dir/no tags.flac", None, None)]);

        assert!(
            export.text.contains("#EXTINF:-1,no tags\n"),
            "{}",
            export.text
        );
    }

    #[test]
    fn an_artist_without_a_title_is_not_shown() {
        let export = written(vec![tagged("/music/a.flac", Some("Artist"), None)]);

        assert!(export.text.contains("#EXTINF:-1,a\n"), "{}", export.text);
    }

    #[test]
    fn a_line_break_in_a_tag_cannot_break_the_file() {
        let export = written(vec![tagged("/music/a.flac", Some("A\r\nB"), Some("T\nU"))]);

        assert_eq!(export.text, "#EXTM3U\n#EXTINF:-1,A  B - T U\na.flac\n");
    }

    #[test]
    fn a_relative_name_that_starts_with_a_hash_is_written_so_it_is_not_a_comment() {
        let export = written(vec![tagged("/music/#1.flac", None, None)]);

        assert!(export.text.ends_with("\n./#1.flac\n"), "{}", export.text);
        assert_eq!(
            read(&export.text),
            [Source::File(PathBuf::from("/music/#1.flac"))]
        );
    }

    #[test]
    fn paths_that_a_text_file_cannot_hold_are_skipped_and_reported_in_order() {
        let bad = [
            PathBuf::from("/music/new\nline.flac"),
            PathBuf::from("/music/carriage\rreturn.flac"),
            PathBuf::from("/music/ leading.flac"),
            PathBuf::from("/music/trailing.flac "),
            PathBuf::from(std::ffi::OsStr::from_bytes(b"/music/se\xf1or.flac")),
            PathBuf::from("/music"),
        ];
        let mut tracks = vec![tagged("/music/fine.flac", None, None)];
        tracks.extend(bad.iter().map(|path| tagged(path.clone(), None, None)));
        tracks.push(tagged("/music/also fine.flac", None, None));

        let export = written(tracks);

        assert_eq!(
            export.skipped,
            bad.iter().cloned().map(Source::File).collect::<Vec<_>>()
        );
        assert_eq!(
            read(&export.text),
            [
                Source::File(PathBuf::from("/music/fine.flac")),
                Source::File(PathBuf::from("/music/also fine.flac"))
            ]
        );
    }

    #[test]
    fn a_destination_with_no_directory_writes_paths_as_they_are() {
        let list = playlist_of(vec![tagged("sub/a.flac", None, None)]);

        let export = write_m3u(&list, Path::new("list.m3u8"));

        assert!(export.text.ends_with("\nsub/a.flac\n"), "{}", export.text);
    }

    proptest! {
        #[test]
        fn no_text_makes_the_parser_panic_or_invent_lines(text in any::<String>()) {
            let found = read(&text);

            prop_assert!(found.len() <= text.lines().count());
        }

        #[test]
        fn every_listed_name_comes_back_in_order_whatever_the_line_endings(
            names in prop::collection::vec("[a-zA-Z0-9_][a-zA-Z0-9_ ./-]{0,20}[a-zA-Z0-9_]", 0..12),
            crlf in any::<bool>(),
            bom in any::<bool>(),
        ) {
            let end = if crlf { "\r\n" } else { "\n" };
            let mut text = String::new();
            if bom {
                text.push('\u{feff}');
            }
            for name in &names {
                text.push_str(name);
                text.push_str(end);
                text.push_str("# a comment");
                text.push_str(end);
            }

            let expected: Vec<PathBuf> =
                names.iter().map(|name| Path::new("/music").join(name)).collect();
            prop_assert_eq!(paths(&text), expected);
        }

        #[test]
        fn lines_made_only_of_comments_and_whitespace_list_nothing(
            lines in prop::collection::vec("[ \t]*(#[^\r\n]*)?", 0..20),
        ) {
            prop_assert_eq!(paths(&lines.join("\n")), Vec::<PathBuf>::new());
        }

        #[test]
        fn what_is_written_is_read_back_whatever_the_names(
            names in prop::collection::vec(
                (any::<bool>(), prop::collection::vec("[a-zA-Z0-9 #._é-]{1,8}", 1..4)),
                0..12,
            ),
        ) {
            let paths: Vec<PathBuf> = names
                .iter()
                .map(|(here, segments)| {
                    let root = if *here { "/music" } else { "/elsewhere" };
                    Path::new(root).join(segments.join("/"))
                })
                .collect();
            let export = written(paths.iter().map(|path| tagged(path.clone(), None, None)).collect());

            let representable = |path: &PathBuf| {
                let shown = path.strip_prefix("/music").unwrap_or(path).to_str().unwrap_or("");
                !shown.is_empty() && shown == shown.trim()
            };
            let expected: Vec<Source> = paths
                .iter()
                .filter(|path| representable(path))
                .cloned()
                .map(Source::File)
                .collect();
            prop_assert_eq!(read(&export.text), expected);
            prop_assert_eq!(
                export.skipped.len(),
                paths.iter().filter(|path| !representable(path)).count()
            );
        }
    }
}
