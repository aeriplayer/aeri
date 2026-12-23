//! Counting what a file holds from its bytes alone, so that nothing a parser passes over is lost
//! unnoticed, and comparing what a write must leave as it was. Of a tag only ids, keys, sizes,
//! whether a frame is grouped and whether its padding is zeros are read.

use std::borrow::Cow;
use std::io::Read as _;

use lofty::id3::v2::util::synchsafe::UnsynchronizedStream;
use lofty::id3::v2::{upgrade_v2, upgrade_v3};

/// Why a file whose tags are not followed by its audio is not written.
pub(super) const MISPLACED_AUDIO: &str = "its audio does not start where its tags end";

/// One `ID3v2` frame of a file.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct FrameId {
    /// The id as `lofty` names the frame it parses.
    pub(super) parsed: String,
    /// The id as the file has it.
    pub(super) written: String,
    /// Whether it has a group identifier.
    pub(super) grouped: bool,
}

/// The length of the `ID3v2` tag `bytes` start with, its header and footer included.
pub(super) fn id3v2_len(bytes: &[u8]) -> Option<usize> {
    let header: &[u8; 10] = bytes.first_chunk()?;
    if !header.starts_with(b"ID3") {
        return None;
    }
    let footer = if header[3] >= 3 && header[5] & 0x10 != 0 {
        10
    } else {
        0
    };
    Some(10 + syncsafe(&header[6..])? + footer)
}

/// Whether `bytes` end with an `ID3v2` tag that starts after the one they begin with: a footer
/// whose size leads back to a header.
pub(super) fn ends_with_id3v2_footer(bytes: &[u8]) -> bool {
    let Some(footer) = bytes.last_chunk::<10>() else {
        return false;
    };
    // No version byte is ever 0xFF.
    footer.starts_with(b"3DI")
        && footer[3] < 0xFF
        && footer[4] < 0xFF
        && syncsafe(&footer[6..])
            .and_then(|size| bytes.len().checked_sub(size.checked_add(20)?))
            .filter(|&at| at >= id3v2_len(bytes).unwrap_or(0))
            .is_some_and(|at| bytes[at..].starts_with(b"ID3"))
}

/// The length of `bytes` without the APE tag they end with, by the size its footer gives. `None`
/// when they end with none.
pub(super) fn without_ape(bytes: &[u8]) -> Option<usize> {
    let footer: &[u8; 32] = bytes.last_chunk()?;
    if !footer.starts_with(b"APETAGEX") {
        return None;
    }
    // The size counts the items and this footer, not the header the flags may announce.
    let size = usize::try_from(u32::from_le_bytes(*footer[12..].first_chunk()?)).ok()?;
    let header = if footer[23] & 0x80 != 0 { 32 } else { 0 };
    let length = (size >= 32).then(|| size.checked_add(header))??;
    bytes.len().checked_sub(length)
}

/// The length of `bytes` without the `ID3v1` tags they end with.
///
/// An APE footer's preamble, `APETAGEX`, holds `TAG` where such a tag would start, and an APE
/// tag that ends the bytes may hold it anywhere.
fn without_id3v1(bytes: &[u8]) -> usize {
    let start = id3v2_len(bytes).unwrap_or(0);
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
        let shorter = without_ape(rest).unwrap_or_else(|| without_id3v1(rest));
        if shorter == end {
            return ends_with_id3v2_footer(rest);
        }
        end = shorter;
    }
}

/// What `bytes` end with: APE and `ID3v1` tags, in any number and order.
#[derive(Debug)]
pub(super) struct EndTags {
    /// The length of the bytes without them.
    pub(super) before: usize,
    pub(super) id3v1: bool,
    pub(super) ape: bool,
}

/// Whether the 128 bytes of `tag`, which start with `TAG`, are laid out as an `ID3v1` tag. Audio
/// can hold any bytes, so the mark alone is not enough to cut them.
fn is_id3v1(tag: &[u8]) -> bool {
    // Title, artist, album, year and comment, which `ID3v1.1` ends with a NUL and a track number
    // of any value. The genre that follows may be any byte too.
    tag.get(3..127).is_some_and(|text| {
        let text = match text {
            [text @ .., 0, _track] => text,
            text => text,
        };
        text.iter()
            .all(|&byte| byte == 0 || !byte.is_ascii_control())
    })
}

/// The tags `bytes` end with. The error says why they cannot be told from what comes before them:
/// an APE tag that is not whole, so that its size cannot be trusted to say where it starts, or
/// bytes with the mark of an `ID3v1` tag that are none.
pub(super) fn end_tags(bytes: &[u8]) -> Result<EndTags, &'static str> {
    let mut tags = EndTags {
        before: bytes.len(),
        id3v1: false,
        ape: false,
    };
    loop {
        let rest = &bytes[..tags.before];
        if rest
            .last_chunk::<32>()
            .is_some_and(|footer| footer.starts_with(b"APETAGEX"))
        {
            tags.before = whole_ape(rest).ok_or("its APE tag is damaged")?;
            tags.ape = true;
        } else {
            let shorter = without_id3v1(rest);
            if shorter == tags.before {
                return Ok(tags);
            }
            if !rest[shorter..].chunks(128).all(is_id3v1) {
                return Err("the 128 bytes at its end start with TAG but are no ID3v1 tag");
            }
            tags.before = shorter;
            tags.id3v1 = true;
        }
    }
}

/// [`without_ape`], when the header the footer announces is there and the items it counts fill
/// the size it gives.
fn whole_ape(bytes: &[u8]) -> Option<usize> {
    let start = without_ape(bytes)?;
    let (tag, footer) = bytes.get(start..)?.split_last_chunk::<32>()?;
    let mut items = if footer[23] & 0x80 != 0 {
        let (header, items) = tag.split_first_chunk::<32>()?;
        header.starts_with(b"APETAGEX").then_some(items)?
    } else {
        tag
    };
    for _ in 0..u32::from_le_bytes(*footer[16..].first_chunk()?) {
        // The value's length and flags, the key up to its NUL, then the value.
        let (length, after) = items.split_first_chunk::<4>()?;
        let length = usize::try_from(u32::from_le_bytes(*length)).ok()?;
        let key = after.get(4..)?;
        let nul = key.iter().position(|&byte| byte == 0)?;
        items = key.get(nul.checked_add(1)?.checked_add(length)?..)?;
    }
    items.is_empty().then_some(start)
}

/// Four bytes of seven bits each.
fn syncsafe(bytes: &[u8]) -> Option<usize> {
    let bytes: &[u8; 4] = bytes.first_chunk()?;
    bytes
        .iter()
        .all(|&byte| byte < 0x80)
        .then(|| bytes.iter().fold(0, |n, &byte| n * 128 + usize::from(byte)))
}

fn big_endian(bytes: &[u8]) -> usize {
    bytes.iter().fold(0, |n, &byte| n * 256 + usize::from(byte))
}

/// The frames of the `ID3v2` tag `bytes` start with. The error says why the tag cannot be removed
/// by the size it declares: its frames cannot be walked, or something other than the zeros of its
/// padding follows them, which may be audio that a size too large takes in.
pub(super) fn frames(bytes: &[u8]) -> Result<Vec<FrameId>, &'static str> {
    let (frames, padded) = walk_frames(bytes).ok_or("its ID3v2 frames do not fill the tag")?;
    padded
        .then_some(frames)
        .ok_or("its ID3v2 tag holds more than zero padding after its frames")
}

/// The frames [`frames`] gives, and whether only zeros follow them. `None` when they cannot be
/// walked to the padding or the end of the tag.
fn walk_frames(bytes: &[u8]) -> Option<(Vec<FrameId>, bool)> {
    let header: &[u8; 10] = bytes.first_chunk()?;
    let (version, flags) = (header[3], header[5]);
    if !header.starts_with(b"ID3") || !(2..=4).contains(&version) {
        return None;
    }
    let size = syncsafe(&header[6..])?;
    let body = bytes.get(10..10 + size)?;
    // Before `ID3v2.4` the whole tag is unsynchronised; since then each frame is, inside its size.
    let body: Cow<'_, [u8]> = if version < 4 && flags & 0x80 != 0 {
        let mut plain = Vec::new();
        UnsynchronizedStream::new(body)
            .read_to_end(&mut plain)
            .ok()?;
        plain.into()
    } else {
        body.into()
    };
    let mut rest: &[u8] = &body;
    if version > 2 && flags & 0x40 != 0 {
        let length = rest.get(..4)?;
        // `ID3v2.3`'s size leaves itself out.
        let extended = if version == 3 {
            big_endian(length).checked_add(4)?
        } else {
            syncsafe(length)?
        };
        rest = rest.get(extended..)?;
    }

    let header_len = if version == 2 { 6 } else { 10 };
    let mut frames = Vec::new();
    while rest.first().is_some_and(|&byte| byte != 0) {
        let head = rest.get(..header_len)?;
        // Some writers put a three-letter id in an `ID3v2.3` tag.
        let letters = if version == 2 || (version == 3 && head[3] == 0) {
            3
        } else {
            4
        };
        let id = str::from_utf8(&head[..letters]).ok()?;
        if !id
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
        {
            return None;
        }
        let size = match version {
            2 => big_endian(&head[3..6]),
            3 => big_endian(&head[4..8]),
            _ => syncsafe(&head[4..8])?,
        };
        let parsed = match version {
            _ if letters == 3 => upgrade_v2(id),
            3 => upgrade_v3(id),
            _ => None,
        };
        let grouped = match version {
            3 => head[9] & 0x20 != 0,
            4 => head[9] & 0x40 != 0,
            _ => false,
        };
        frames.push(FrameId {
            parsed: parsed.unwrap_or(id).to_owned(),
            written: id.to_owned(),
            grouped,
        });
        rest = rest.get(header_len.checked_add(size)?..)?;
    }
    Some((frames, rest.iter().all(|&byte| byte == 0)))
}

/// A FLAC's metadata blocks as `(type, body)`, and what follows the last.
type Blocks<'a> = (Vec<(u8, &'a [u8])>, &'a [u8]);

/// The blocks of the FLAC file `bytes`, after any `ID3v2` tag. `None` when they cannot be walked.
fn blocks(bytes: &[u8]) -> Option<Blocks<'_>> {
    let start = id3v2_len(bytes).unwrap_or(0);
    let mut rest = bytes.get(start..)?.strip_prefix(b"fLaC")?;
    let mut blocks = Vec::new();
    loop {
        let (header, after) = rest.split_first_chunk::<4>()?;
        let length = big_endian(&header[1..]);
        let (block, after) = after.split_at_checked(length)?;
        blocks.push((header[0] & 0x7F, block));
        if header[0] & 0x80 != 0 {
            return Some((blocks, after));
        }
        rest = after;
    }
}

/// What follows the last metadata block of the FLAC file `bytes`. `None` when its metadata
/// blocks cannot be walked.
pub(super) fn flac_audio(bytes: &[u8]) -> Option<&[u8]> {
    blocks(bytes).map(|(_, audio)| audio)
}

/// The bytes of each `VORBIS_COMMENT` block of the FLAC file `bytes`, after any `ID3v2` tag.
/// `None` when its metadata blocks cannot be walked.
pub(super) fn comment_blocks(bytes: &[u8]) -> Option<Vec<&[u8]>> {
    let (blocks, _) = blocks(bytes)?;
    Some(
        blocks
            .into_iter()
            .filter_map(|(kind, block)| (kind == 4).then_some(block))
            .collect(),
    )
}

/// What the FLAC `written` changed of `original` that a write must not: any metadata block but
/// padding, comments and pictures, or anything after the last block.
pub(super) fn flac_difference(original: &[u8], written: &[u8]) -> Option<&'static str> {
    const BLOCK: &str = "a metadata block";
    let kept = |bytes| {
        let (mut blocks, audio) = blocks(bytes)?;
        // `PADDING`, `VORBIS_COMMENT` and `PICTURE`.
        blocks.retain(|(kind, _)| !matches!(kind, 1 | 4 | 6));
        Some((blocks, audio))
    };
    let (Some((blocks, audio)), Some((new_blocks, new_audio))) = (kept(original), kept(written))
    else {
        return Some(BLOCK);
    };
    if blocks == new_blocks {
        (audio != new_audio).then_some("the audio")
    } else {
        Some(BLOCK)
    }
}

/// The bit rates of MPEG-1 Layer III in kbit/s, from index 1.
const MPEG1_BIT_RATES: [usize; 14] = [
    32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
];

/// Those of MPEG-2 and MPEG-2.5.
const MPEG2_BIT_RATES: [usize; 14] = [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

/// What every frame of one MPEG stream has alike.
#[derive(PartialEq, Eq, Clone, Copy)]
struct MpegStream {
    version: u8,
    sample_rate: usize,
    channels: u8,
}

/// The stream of the MPEG Layer III frame `bytes` start with, and the length its header gives it.
/// `None` for anything else, a free bit rate included: its header gives no length.
fn mpeg_frame(bytes: &[u8]) -> Option<(MpegStream, usize)> {
    let &[0xFF, second, third, fourth] = bytes.first_chunk()? else {
        return None;
    };
    // The rest of the sync word, and Layer III.
    if second & 0xE6 != 0xE2 {
        return None;
    }
    let version = (second >> 3) & 0b11;
    let (bit_rates, bytes_per_slot, divisor) = match version {
        0b11 => (&MPEG1_BIT_RATES, 144, 1),
        0b10 => (&MPEG2_BIT_RATES, 72, 2),
        0b00 => (&MPEG2_BIT_RATES, 72, 4),
        _ => return None,
    };
    let bit_rate = bit_rates.get(usize::from(third >> 4).checked_sub(1)?)?;
    let sample_rate = [44_100, 48_000, 32_000].get(usize::from((third >> 2) & 0b11))? / divisor;
    let padding = usize::from((third >> 1) & 1);
    let stream = MpegStream {
        version,
        sample_rate,
        // The channel mode `0b11` is one channel; every other is two.
        channels: match fourth >> 6 {
            0b11 => 1,
            _ => 2,
        },
    };
    Some((
        stream,
        bytes_per_slot * bit_rate * 1000 / sample_rate + padding,
    ))
}

/// Whether `audio` starts with MPEG Layer III frames: one at its first byte and the next two where
/// each length says they are. Fewer do when the last of them ends where `audio` does.
///
/// `symphonia` does not say this: it skips what it cannot read on the way to the first frame, and
/// keeps to itself where that is.
pub(super) fn starts_with_mpeg_frames(audio: &[u8]) -> bool {
    let mut rest = audio;
    let mut first = None;
    for _ in 0..3 {
        let Some((stream, length)) = mpeg_frame(rest) else {
            return false;
        };
        let Some(after) = rest.get(length..) else {
            return false;
        };
        if *first.get_or_insert(stream) != stream {
            return false;
        }
        if after.is_empty() {
            break;
        }
        rest = after;
    }
    true
}

/// What follows the `ID3v2` tag, if any. `None` when the tag says it is longer than the file.
fn after_id3v2(bytes: &[u8]) -> Option<&[u8]> {
    bytes.get(id3v2_len(bytes).unwrap_or(0)..)
}

/// What the MP3 `written` changed of `original` after the `ID3v2` tag.
pub(super) fn mp3_difference(original: &[u8], written: &[u8]) -> Option<&'static str> {
    let kept = match (after_id3v2(original), after_id3v2(written)) {
        (Some(old), Some(new)) => old == new,
        _ => false,
    };
    (!kept).then_some("the audio")
}

/// The key of each comment in a `VORBIS_COMMENT` block: what comes before `=`, or all of a
/// comment without one. `None` when the block cannot be walked to its end.
pub(super) fn comment_keys(block: &[u8]) -> Option<Vec<&[u8]>> {
    fn counted<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
        let (length, after) = rest.split_first_chunk::<4>()?;
        let length = usize::try_from(u32::from_le_bytes(*length)).ok()?;
        let (counted, after) = after.split_at_checked(length)?;
        *rest = after;
        Some(counted)
    }
    let mut rest = block;
    counted(&mut rest)?; // the vendor
    let (count, after) = rest.split_first_chunk::<4>()?;
    rest = after;
    let mut keys = Vec::new();
    for _ in 0..u32::from_le_bytes(*count) {
        let comment = counted(&mut rest)?;
        keys.extend(comment.split(|&byte| byte == b'=').next());
    }
    rest.is_empty().then_some(keys)
}
