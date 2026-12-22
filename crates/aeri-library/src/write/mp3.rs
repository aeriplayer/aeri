//! An MP3's canonical form: one `ID3v2.4` tag, its text in UTF-8, and no `ID3v1` or APE tag.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::sync::Arc;

use aeri_core::FieldName;
use lofty::TextEncoding;
use lofty::file::AudioFile as _;
use lofty::id3::v2::{
    CommentFrame, ExtendedTextFrame, Frame, FrameId, Id3v2Tag, Id3v2Version, TextInformationFrame,
};
use lofty::io::FileLike;
use lofty::mpeg::MpegFile;
use lofty::tag::{TagExt as _, TagType};

use crate::read::{self, Id3Frame, Origin, Raw, genre, map};
use crate::write::check::{Contents, agree, chain, failed, parse_options, write_options};
use crate::write::{Normalization, OtherTag, WritableTags, WriteError, walk};

/// The frames `ID3v2.4` removed without a successor.
const REMOVED: [&str; 4] = ["EQUA", "RVAD", "TRDA", "TSIZ"];

/// The text frames a new field is written as, when its name is one. Any other name without a
/// rule is a `TXXX` description.
const NEW_TEXT: [&str; 29] = [
    "TIT1", "TIT3", "TOAL", "TSRC", "TPE3", "TPE4", "TOPE", "TEXT", "TOLY", "TENC", "TBPM", "TLEN",
    "TKEY", "TLAN", "TFLT", "TMED", "TMOO", "TCOP", "TPRO", "TPUB", "TOWN", "TRSN", "TRSO", "TOFN",
    "TDLY", "TSSE", "TSOA", "TSOP", "TSOT",
];

/// What a frame holds, when a write builds it anew from the fields.
struct Field<'a> {
    id: &'a str,
    description: &'a str,
    text: Cow<'a, str>,
    encoding: TextEncoding,
}

fn field_of<'a>(frame: &'a Frame<'_>) -> Option<Field<'a>> {
    let id = frame.id_str();
    let (description, text, encoding) = match frame {
        Frame::Text(frame) => ("", Cow::from(&*frame.value), frame.encoding),
        Frame::Timestamp(frame) => ("", frame.timestamp.to_string().into(), frame.encoding),
        Frame::UserText(frame) if !frame.description.is_empty() => (
            &*frame.description,
            Cow::from(&*frame.content),
            frame.encoding,
        ),
        Frame::Comment(frame) => (
            &*frame.description,
            Cow::from(&*frame.content),
            frame.encoding,
        ),
        _ => return None,
    };
    Some(Field {
        id,
        description,
        text,
        encoding,
    })
}

/// `lofty`'s frames as the reader's raw tags, named and dated by the reader's own functions.
fn raws(tag: &Id3v2Tag) -> Vec<Raw> {
    let fields: Vec<Field<'_>> = tag.into_iter().filter_map(field_of).collect();
    read::id3_raws(fields.iter().map(|field| Id3Frame {
        // `lofty` upgrades `ID3v2.2`'s year to `TDRC`, which the reader cannot join a date to.
        id: if tag.original_version() == Id3v2Version::V2 && field.id == "TDRC" {
            "TYER"
        } else {
            field.id
        },
        description: field.description,
        text: vec![&field.text],
    }))
}

/// Refuses a file with more frames of an id aeri reads than `symphonia` gives tags of it: one it
/// passes over is not among those a write builds the tag from.
fn all_seen(frames: &[walk::FrameId], before: &Contents) -> Result<(), WriteError> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for frame in frames {
        let id = read::four_letter_id(&frame.written);
        if Origin::of(id) != Origin::Kept && !REMOVED.contains(&id) {
            *counts.entry(id).or_default() += 1;
        }
    }
    for (id, count) in counts {
        if before.ids.get(id).copied().unwrap_or(0) < count {
            return Err(WriteError::WouldLose {
                path: before.path(),
                what: format!("a {id} frame aeri cannot read").into(),
            });
        }
    }
    Ok(())
}

/// Refuses a write whose tag holds fewer frames of an id aeri does not read than the file had.
/// `lofty` keeps one of some repeats and does not write some frames at all, and `symphonia` passes
/// over some of those, so reading the written file back cannot see each one go.
fn all_written(
    frames: &[walk::FrameId],
    written: &[walk::FrameId],
    before: &Contents,
) -> Result<(), WriteError> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for frame in frames {
        let id = read::four_letter_id(&frame.written);
        if Origin::of(id) == Origin::Kept && !REMOVED.contains(&id) {
            *counts.entry(&frame.parsed).or_default() += 1;
        }
    }
    for (id, count) in counts {
        if written.iter().filter(|frame| frame.written == id).count() < count {
            return Err(WriteError::WouldLose {
                path: before.path(),
                what: format!("a {id} frame").into(),
            });
        }
    }
    Ok(())
}

/// Records each id with fewer grouped frames in what was written than the file had. A frame kept
/// as it is keeps its group identifier; one built anew does not. A dropped frame is already said.
fn ungrouped(frames: &[walk::FrameId], written: &[walk::FrameId], done: &mut Vec<Normalization>) {
    let grouped = |frames: &[walk::FrameId], id: &str| {
        frames
            .iter()
            .filter(|frame| frame.grouped && frame.parsed == id)
            .count()
    };
    for frame in frames.iter().filter(|frame| frame.grouped) {
        let id = read::four_letter_id(&frame.written);
        let change = Normalization::GroupDropped { id: id.into() };
        if grouped(written, &frame.parsed) < grouped(frames, &frame.parsed)
            && !done.contains(&change)
            && !done.contains(&Normalization::FrameDropped { id: id.into() })
        {
            done.push(change);
        }
    }
}

/// Records each number the file holds with spaces around it, or with a slash and no total, where
/// the number written is the same without them.
fn numbers(before: &Contents, tags: &WritableTags, done: &mut Vec<Normalization>) {
    for named in map::name(map::ID3, &before.raws) {
        let written = tags.tags().get(&named.field).first();
        if written.map_or("", |value| value) != named.raw.value {
            continue;
        }
        let field: FieldName = named.field.as_str().into();
        let trimmed = named.raw.padded.then(|| Normalization::NumberTrimmed {
            field: field.clone(),
        });
        let slash = named
            .raw
            .bare_slash
            .then_some(Normalization::SlashDropped { field });
        for change in trimmed.into_iter().chain(slash) {
            if !done.contains(&change) {
                done.push(change);
            }
        }
    }
}

/// The fields a write leaves out: those whose every value is from a frame it drops.
pub(super) fn dropped(before: &Contents, done: &[Normalization]) -> BTreeSet<String> {
    let named = map::name(map::ID3, &before.raws);
    let (gone, stays): (Vec<_>, Vec<_>) = named
        .into_iter()
        .filter(|named| !named.raw.value.is_empty())
        .partition(|named| is_dropped(named.raw, done));
    gone.into_iter()
        .filter(|gone| !stays.iter().any(|stays| stays.field == gone.field))
        .map(|named| named.field)
        .collect()
}

/// Whether `raw` is from a frame `done` drops.
fn is_dropped(raw: &Raw, done: &[Normalization]) -> bool {
    raw.origin == Origin::Text
        && done
            .iter()
            .any(|change| matches!(change, Normalization::FrameDropped { id } if **id == *raw.key))
}

/// Where a field is written.
enum Target<'a> {
    /// A text or timestamp frame: the two are written alike.
    Text(&'a str),
    UserText(&'a str),
    Comment(&'a str),
    /// One half of `TRCK` or `TPOS`.
    Pair {
        id: &'a str,
        total: bool,
    },
}

impl<'a> Target<'a> {
    /// The place `key` of a rule in `map` names.
    fn of_rule(key: &'a str) -> Self {
        if let Some((id, half)) = key.split_once('/') {
            Self::Pair {
                id,
                total: half == "TOTAL",
            }
        } else if let Some(description) = key.strip_prefix("TXXX:") {
            Self::UserText(description)
        } else {
            match Origin::of(key) {
                Origin::Comment => Self::Comment(""),
                _ => Self::Text(key),
            }
        }
    }

    /// The place the file holds `raw`, if a write can put a value there.
    fn of_raw(raw: &'a Raw) -> Option<Self> {
        match raw.origin {
            Origin::Text | Origin::Timestamp => Some(Self::Text(&raw.key)),
            Origin::UserText => Some(Self::UserText(&raw.source)),
            // A comment without a description has a rule, so this one has one.
            Origin::Comment => Some(Self::Comment(&raw.source)),
            Origin::Kept | Origin::Vorbis => None,
        }
    }

    /// The place of a field the file does not have.
    fn new_field(name: &'a str) -> Self {
        // `TDRC` is `DATE`'s frame, so a field of that name stays apart from it.
        if NEW_TEXT.contains(&name) || (Origin::of(name) == Origin::Timestamp && name != "TDRC") {
            Self::Text(name)
        } else {
            Self::UserText(name)
        }
    }

    fn label(&self) -> Cow<'a, str> {
        match *self {
            Self::Text(id) | Self::Pair { id, .. } => id.into(),
            Self::UserText(description) => format!("TXXX:{description}").into(),
            Self::Comment("") => "COMM".into(),
            Self::Comment(description) => format!("COMM:{description}").into(),
        }
    }
}

/// The frame the file holds `raw` in, spelled as it has it.
fn label_of(raw: &Raw) -> Cow<'_, str> {
    match raw.origin {
        Origin::UserText => format!("TXXX:{}", raw.source).into(),
        Origin::Comment if raw.key != "COMM" => format!("COMM:{}", raw.source).into(),
        _ => raw.source.split('/').next().unwrap_or(&raw.source).into(),
    }
}

/// What the move of `field`'s values from `origins` to `target` changes.
fn moved(field: &FieldName, origins: &[&Raw], target: &Target<'_>, done: &mut Vec<Normalization>) {
    let to = target.label();
    let mut frames = BTreeSet::new();
    for raw in origins.iter().filter(|raw| raw.origin != Origin::Kept) {
        let from = label_of(raw);
        if from == to {
            frames.insert(raw.frame);
            continue;
        }
        let change = Normalization::KeyChanged {
            field: field.clone(),
            from: from.into(),
            to: (&*to).into(),
        };
        if !done.contains(&change) {
            done.push(change);
        }
    }
    if frames.len() > 1 {
        done.push(Normalization::FramesJoined {
            field: field.clone(),
            frames: frames.len(),
        });
    }
}

fn frame_id(id: &str, before: &Contents) -> Result<FrameId<'static>, WriteError> {
    FrameId::new(id.to_owned()).map_err(|error| WriteError::Encode {
        path: before.path(),
        reason: chain(&error),
    })
}

fn text_frame(id: &str, text: String, before: &Contents) -> Result<Frame<'static>, WriteError> {
    let id = frame_id(id, before)?;
    Ok(Frame::Text(TextInformationFrame::new(
        id,
        TextEncoding::UTF8,
        text,
    )))
}

/// Puts the frames `tags` give into `tag`, from which those of the file have been taken.
fn build(
    tag: &mut Id3v2Tag,
    languages: &BTreeMap<String, [u8; 3]>,
    before: &Contents,
    tags: &WritableTags,
    done: &mut Vec<Normalization>,
) -> Result<(), WriteError> {
    let dropped = dropped(before, done);
    let named = map::name(map::ID3, &before.raws);
    let mut pairs: BTreeMap<&str, [Option<&str>; 2]> = BTreeMap::new();
    for (field, values) in tags.tags().iter() {
        let name = field.as_str();
        if dropped.contains(name) {
            continue;
        }
        let origins: Vec<&Raw> = named
            .iter()
            .filter(|named| named.field == name && !named.raw.value.is_empty())
            .map(|named| named.raw)
            .filter(|raw| !is_dropped(raw, done))
            .collect();
        let rule = map::ID3.iter().find(|rule| rule.field == name);
        let target = match rule.and_then(|rule| rule.keys.first()) {
            Some(key) => Target::of_rule(key),
            None if origins.is_empty() => Target::new_field(name),
            // What cannot be written stays in the frame it is in.
            None => match origins.iter().find_map(|raw| Target::of_raw(raw)) {
                Some(target) => target,
                None => continue,
            },
        };
        moved(field, &origins, &target, done);
        let joined = || {
            let values: Vec<&str> = values.iter().map(|value| &**value).collect();
            values.join("\0")
        };
        match target {
            Target::Pair { id, total } => {
                pairs.entry(id).or_default()[usize::from(total)] = values.first().map(Arc::as_ref);
            }
            Target::Text(id) => drop(tag.insert(text_frame(id, joined(), before)?)),
            Target::UserText(description) => {
                drop(tag.insert(Frame::UserText(ExtendedTextFrame::new(
                    TextEncoding::UTF8,
                    description.to_owned(),
                    joined(),
                ))));
            }
            Target::Comment(description) => {
                if values.len() > 1 {
                    return Err(WriteError::OneValueOnly {
                        path: before.path(),
                        field: field.clone(),
                        count: values.len(),
                    });
                }
                let language = languages.get(description).copied().unwrap_or(*b"eng");
                drop(tag.insert(Frame::Comment(CommentFrame::new(
                    TextEncoding::UTF8,
                    language,
                    description.to_owned(),
                    joined(),
                ))));
            }
        }
    }
    for (id, [number, total]) in pairs {
        let number = number.unwrap_or_default();
        let text = total.map_or_else(|| number.to_owned(), |total| format!("{number}/{total}"));
        drop(tag.insert(text_frame(id, text, before)?));
    }
    Ok(())
}

/// What becomes of the file's frames: those a write builds anew or `ID3v2.4` has no place for are
/// left out, and every other is kept as `lofty` parsed it.
fn kept(parsed: Id3v2Tag) -> Id3v2Tag {
    let mut kept = Id3v2Tag::default();
    for frame in parsed {
        let removed = REMOVED.contains(&read::four_letter_id(frame.id_str()));
        if !removed && field_of(&frame).is_none() {
            drop(kept.insert(frame));
        }
    }
    kept
}

/// Records what the frames of `parsed` and of the file lose by being written as `ID3v2.4`.
fn upgrades(
    parsed: &Id3v2Tag,
    frames: &[walk::FrameId],
    before: &Contents,
    done: &mut Vec<Normalization>,
) {
    let from_minor = match parsed.original_version() {
        Id3v2Version::V2 => Some(2),
        Id3v2Version::V3 => Some(3),
        Id3v2Version::V4 => None,
    };
    if let Some(from_minor) = from_minor {
        done.push(Normalization::Id3v2Upgraded { from_minor });
    }
    if parsed
        .into_iter()
        .filter_map(field_of)
        .any(|field| field.encoding != TextEncoding::UTF8)
    {
        done.push(Normalization::ReencodedUtf8);
    }
    for id in ["EQUA", "RVAD", "TRDA", "TSIZ", "TDAT", "TIME"] {
        let in_raws = before
            .raws
            .iter()
            .any(|raw| raw.origin == Origin::Text && raw.key == id);
        let removed = REMOVED.contains(&id)
            && frames
                .iter()
                .any(|frame| read::four_letter_id(&frame.written) == id);
        if in_raws || removed {
            done.push(Normalization::FrameDropped { id: id.into() });
        }
    }
    for field in parsed.into_iter().filter_map(field_of) {
        if field.text.split('\0').all(str::is_empty) {
            let key = match field.description {
                "" => field.id.to_owned(),
                description => format!("{}:{description}", field.id),
            };
            let change = Normalization::EmptyDropped { key: key.into() };
            if !done.contains(&change) {
                done.push(change);
            }
        }
        if read::four_letter_id(field.id) != "TCON" {
            continue;
        }
        for value in field.text.split('\0') {
            let names = genre::names(value);
            if names != [value] {
                done.push(Normalization::GenreResolved {
                    from: value.into(),
                    to: names.join(", ").into(),
                });
            }
        }
    }
    let involved = |raw: &Raw| raw.origin == Origin::Kept && raw.key == "IPLS";
    if from_minor.is_some() && before.raws.iter().any(involved) {
        done.push(Normalization::KeyChanged {
            field: "TIPL".into(),
            from: "IPLS".into(),
            to: "TIPL".into(),
        });
    }
}

/// The length of `bytes` without the `ID3v1` tags they end with.
///
/// An APE footer's preamble, `APETAGEX`, holds `TAG` where such a tag would start, and an APE
/// tag that ends the bytes may hold it anywhere.
fn without_id3v1(bytes: &[u8]) -> usize {
    let start = walk::id3v2_len(bytes).unwrap_or(0);
    let mut end = bytes.len();
    while let Some(at) = end.checked_sub(128).filter(|&at| at >= start)
        && bytes[at..end].starts_with(b"TAG")
        && !bytes[..end]
            .last_chunk::<32>()
            .is_some_and(|footer| footer.starts_with(b"APETAGEX"))
        && !at
            .checked_sub(3)
            .is_some_and(|preamble| bytes[preamble..end].starts_with(b"APETAGEX"))
    {
        end = at;
    }
    end
}

/// Whether an `ID3v2` tag ends `bytes`, or has only `ID3v1` and APE tags after it.
pub(super) fn has_id3v2_at_end(bytes: &[u8]) -> bool {
    let mut end = bytes.len();
    loop {
        let rest = &bytes[..end];
        let shorter = walk::without_ape(rest).unwrap_or_else(|| without_id3v1(rest));
        if shorter == end {
            return walk::ends_with_id3v2_footer(rest);
        }
        end = shorter;
    }
}

/// Cuts `file`, which holds `bytes`, to `length`, and says whether that removed anything.
fn cut<F: FileLike>(file: &mut F, bytes: &[u8], length: usize) -> std::io::Result<bool> {
    if length == bytes.len() {
        return Ok(false);
    }
    file.truncate(length as u64)?;
    Ok(true)
}

pub(super) fn rewrite<F>(
    file: &mut F,
    bytes: &[u8],
    before: &Contents,
    tags: &WritableTags,
    done: &mut Vec<Normalization>,
) -> Result<(), WriteError>
where
    F: FileLike,
{
    let not_strict = |reason| WriteError::NotStrict {
        path: before.path(),
        reason,
    };
    // Neither parser reads a tag there, so a write would leave it behind, unseen.
    if has_id3v2_at_end(bytes) {
        return Err(not_strict("it has an ID3v2 tag at the end".into()));
    }
    // `lofty`'s strict parse refuses an `ID3v1` tag without a four-digit year, and the write
    // removes the tag anyway, so it goes before the parse.
    let kept_bytes = &bytes[..without_id3v1(bytes)];
    let mpeg = MpegFile::read_from(&mut Cursor::new(kept_bytes), parse_options(true))
        .map_err(|error| not_strict(chain(&error)))?;
    let has_frames =
        !(before.raws.is_empty() && before.rest.is_empty() && before.pictures.is_empty());
    // A tag anywhere else would be left behind the one written.
    if has_frames && !bytes.starts_with(b"ID3") {
        return Err(not_strict("its ID3v2 tag is not at the start".into()));
    }
    let parsed = mpeg.id3v2().cloned().unwrap_or_default();
    agree(before, map::ID3, &raws(&parsed), false)?;
    let frames = if mpeg.id3v2().is_some() {
        let frames = walk::frames(bytes)
            .ok_or_else(|| not_strict("its ID3v2 frames do not fill the tag".into()))?;
        all_seen(&frames, before)?;
        upgrades(&parsed, &frames, before, done);
        frames
    } else {
        Vec::new()
    };

    let languages = (&parsed)
        .into_iter()
        .filter_map(|frame| match frame {
            Frame::Comment(frame) => Some((frame.description.to_string(), frame.language)),
            _ => None,
        })
        .collect();
    let mut tag = kept(parsed);
    build(&mut tag, &languages, before, tags, done)?;
    numbers(before, tags, done);

    let io = |source| WriteError::Io {
        path: before.path(),
        source,
    };
    let mut id3v1 = cut(file, bytes, kept_bytes.len()).map_err(io)?;
    file.rewind().map_err(io)?;
    tag.save_to(file, write_options())
        .map_err(|error| failed(before.path(), &error))?;
    if mpeg.ape().is_some() {
        file.rewind().map_err(io)?;
        TagType::Ape
            .remove_from(file, write_options())
            .map_err(|error| failed(before.path(), &error))?;
    }
    let mut written = Vec::new();
    file.rewind().map_err(io)?;
    file.read_to_end(&mut written).map_err(io)?;
    // One that was in front of the APE tag is at the end now.
    id3v1 |= cut(file, &written, without_id3v1(&written)).map_err(io)?;

    // A tag without frames is not written at all.
    let left = if written.starts_with(b"ID3") {
        walk::frames(&written).ok_or_else(|| WriteError::Encode {
            path: before.path(),
            reason: "the frames written do not fill the tag".into(),
        })?
    } else {
        Vec::new()
    };
    all_written(&frames, &left, before)?;
    ungrouped(&frames, &left, done);

    if id3v1 {
        done.push(Normalization::TagRemoved(OtherTag::Id3v1));
    }
    if mpeg.ape().is_some() {
        done.push(Normalization::TagRemoved(OtherTag::Ape));
    }
    Ok(())
}
