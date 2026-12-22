//! Which file keys fill which field.

use crate::read::Raw;

pub(crate) struct Rule {
    pub(crate) field: &'static str,
    pub(crate) keys: &'static [&'static str],
}

const fn rule(field: &'static str, keys: &'static [&'static str]) -> Rule {
    Rule { field, keys }
}

/// Vorbis comment keys, in precedence order within a rule.
pub(crate) const VORBIS: &[Rule] = &[
    rule("TITLE", &["TITLE"]),
    rule("ARTIST", &["ARTIST"]),
    rule("ALBUM", &["ALBUM"]),
    rule("ALBUMARTIST", &["ALBUMARTIST", "ALBUM ARTIST"]),
    rule("DATE", &["DATE"]),
    rule("GENRE", &["GENRE"]),
    rule("TRACKNUMBER", &["TRACKNUMBER"]),
    rule("TOTALTRACKS", &["TOTALTRACKS", "TRACKTOTAL"]),
    rule("DISCNUMBER", &["DISCNUMBER"]),
    rule("TOTALDISCS", &["TOTALDISCS", "DISCTOTAL"]),
    rule("DISCSUBTITLE", &["DISCSUBTITLE"]),
    rule("COMPOSER", &["COMPOSER"]),
    rule("PERFORMER", &["PERFORMER"]),
    rule("COMMENT", &["COMMENT"]),
    rule("REPLAYGAIN_TRACK_GAIN", &["REPLAYGAIN_TRACK_GAIN"]),
    rule("REPLAYGAIN_TRACK_PEAK", &["REPLAYGAIN_TRACK_PEAK"]),
    rule("REPLAYGAIN_ALBUM_GAIN", &["REPLAYGAIN_ALBUM_GAIN"]),
    rule("REPLAYGAIN_ALBUM_PEAK", &["REPLAYGAIN_ALBUM_PEAK"]),
];

/// ID3 frame ids and `TXXX:` descriptions. `/NUMBER` and `/TOTAL` name the two halves of `TRCK`
/// and `TPOS`.
pub(crate) const ID3: &[Rule] = &[
    rule("TITLE", &["TIT2"]),
    rule("ARTIST", &["TPE1"]),
    rule("ALBUM", &["TALB"]),
    rule(
        "ALBUMARTIST",
        &["TPE2", "TXXX:ALBUMARTIST", "TXXX:ALBUM ARTIST"],
    ),
    rule("DATE", &["TDRC", "TYER"]),
    rule("GENRE", &["TCON"]),
    rule("TRACKNUMBER", &["TRCK/NUMBER"]),
    rule("TOTALTRACKS", &["TRCK/TOTAL"]),
    rule("DISCNUMBER", &["TPOS/NUMBER"]),
    rule("TOTALDISCS", &["TPOS/TOTAL"]),
    rule("DISCSUBTITLE", &["TSST"]),
    rule("COMPOSER", &["TCOM"]),
    rule("COMMENT", &["COMM"]),
    rule("REPLAYGAIN_TRACK_GAIN", &["TXXX:REPLAYGAIN_TRACK_GAIN"]),
    rule("REPLAYGAIN_TRACK_PEAK", &["TXXX:REPLAYGAIN_TRACK_PEAK"]),
    rule("REPLAYGAIN_ALBUM_GAIN", &["TXXX:REPLAYGAIN_ALBUM_GAIN"]),
    rule("REPLAYGAIN_ALBUM_PEAK", &["TXXX:REPLAYGAIN_ALBUM_PEAK"]),
];

/// Every key a rule reads after its first, with the rule's field.
pub(crate) fn variants() -> impl Iterator<Item = (&'static str, &'static str)> {
    VORBIS
        .iter()
        .chain(ID3)
        .flat_map(|rule| rule.keys.iter().skip(1).map(|&key| (key, rule.field)))
}

/// What a raw entry becomes: the field it fills and the key it was found under.
pub(crate) struct Named<'a> {
    pub(crate) field: String,
    pub(crate) raw: &'a Raw,
}

/// Names every raw entry, in order.
///
/// Within a rule, the first key in table order that the file has fills the field. Any other key
/// of the rule that the file has keeps a field of its own, named by its `lost` name.
pub(crate) fn name<'a>(rules: &[Rule], raws: &'a [Raw]) -> Vec<Named<'a>> {
    let winners: Vec<Option<&str>> = rules
        .iter()
        .map(|rule| {
            rule.keys
                .iter()
                .find(|key| raws.iter().any(|raw| raw.key.eq_ignore_ascii_case(key)))
                .copied()
        })
        .collect();

    raws.iter()
        .map(|raw| {
            let field = rules
                .iter()
                .zip(&winners)
                .find(|(rule, _)| {
                    rule.keys
                        .iter()
                        .any(|key| raw.key.eq_ignore_ascii_case(key))
                })
                .map_or_else(
                    || raw.unmapped.to_ascii_uppercase(),
                    |(rule, winner)| {
                        if winner.is_some_and(|winner| raw.key.eq_ignore_ascii_case(winner)) {
                            rule.field.to_owned()
                        } else {
                            raw.lost.to_ascii_uppercase()
                        }
                    },
                );
            Named { field, raw }
        })
        .collect()
}
