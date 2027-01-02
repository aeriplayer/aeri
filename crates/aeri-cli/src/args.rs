//! The command line, as `clap` reads it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use aeri_core::{FieldName, ReplayGainMode, Volume};
use aeri_player::{PlaybackOrder, RemoteCommand, Seek, TagEdits, VolumeChange};
use anyhow::{Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};

#[derive(Debug, Parser)]
#[command(version, about)]
pub(crate) struct Cli {
    /// The library database.
    ///
    /// By default it is `~/Library/Application Support/aeri/library.db` on macOS and
    /// `$XDG_DATA_HOME/aeri/library.db` (`~/.local/share` when that is unset) on Linux. Copies of it
    /// are in `library.db.backups` beside it: one a day while aeri runs, unless the library has no
    /// tracks and no playlists, and one before a new version changes its format.
    #[arg(long, global = true, value_name = "PATH")]
    pub(crate) database: Option<PathBuf>,

    /// The settings file. By default it is `config.toml` in the per-user configuration directory,
    /// written with the defaults when it does not exist.
    #[arg(long, global = true, value_name = "PATH")]
    pub(crate) config: Option<PathBuf>,

    #[command(subcommand)]
    pub(crate) command: Command,
}

/// What `aeri folders` can do beside listing them.
#[derive(Debug, Subcommand)]
pub(crate) enum FoldersCommand {
    /// Take a folder out of the library. No file is touched.
    ///
    /// Its tracks leave the library, except those in a playlist or the queue, which stay where
    /// they are and play as before. aeri keeps what it knows of the others, so that scanning the
    /// folder again brings them back without reading the files that have not changed.
    Remove {
        /// One of the folders `aeri folders` lists. It need not exist any more.
        #[arg(value_name = "DIR")]
        directory: PathBuf,
    },
}

/// What one `aeri` asks of another that is running.
#[derive(Debug, Clone, Copy, Subcommand)]
pub(crate) enum Control {
    /// Pause the running aeri. Does nothing when it is already paused.
    ///
    /// The running aeri is `aeri-gui`, or `aeri play` on the same `--database`.
    Pause,

    /// Pause the running aeri, or resume it when paused.
    Toggle,

    /// Stop the running aeri. `aeri play` then exits.
    Stop,

    /// Skip the running aeri to the next track.
    Next,

    /// Take the running aeri to the track before.
    Previous,

    /// Seek in the track the running aeri has loaded.
    Seek {
        /// `+10` or `-10` seconds from where it is, or `1:30` or `1:02:03` from the start.
        #[arg(value_name = "TIME", allow_hyphen_values = true, value_parser = seek_to)]
        time: Seek,
    },

    /// Set the running aeri's volume, or step it.
    Volume {
        /// Decibels below full volume, such as -6 (above 0 is full volume), or `up` or `down`
        /// by 2 dB.
        #[arg(value_name = "DB|up|down", allow_hyphen_values = true, value_parser = volume_change)]
        change: VolumeChange,
    },

    /// Change the order the running aeri plays in.
    Order {
        #[arg(value_enum)]
        order: Order,
    },
}

impl From<Control> for RemoteCommand {
    fn from(control: Control) -> Self {
        match control {
            Control::Pause => Self::Pause,
            Control::Toggle => Self::Toggle,
            Control::Stop => Self::Stop,
            Control::Next => Self::Next,
            Control::Previous => Self::Previous,
            Control::Seek { time } => Self::Seek(time),
            Control::Volume { change } => Self::Volume(change),
            Control::Order { order } => Self::Order(order.into()),
        }
    }
}

/// The track `reconnect` is told of, and its file.
// `required = false` lets both be left out; `requires` still refuses one without the other.
#[derive(Debug, Args)]
pub(crate) struct Named {
    /// The path the file had.
    #[arg(value_name = "OLD", required = false, requires = "new")]
    pub(crate) old: PathBuf,

    /// Where the file is now.
    #[arg(value_name = "NEW", required = false, requires = "old")]
    pub(crate) new: PathBuf,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Play FLAC and MP3 files through the default output device, or with no paths continue
    /// where the last session left off.
    ///
    /// Keys, in a terminal: space pauses or resumes; n and p skip to the next and previous track;
    /// left and right seek 5 seconds; down and up change the volume by 2 dB; o cycles the order;
    /// s stops after the current track, or cancels that; q quits.
    ///
    /// `aeri pause`, `toggle`, `stop`, `next` and `previous` in another terminal control it.
    ///
    /// While `aeri-gui` or another `aeri play` runs on the same `--database`, the paths, the
    /// order, the volume, `--replaygain` and `--format` go to it instead: it replaces what is in
    /// its playlist `play` and plays that, and this command says what started and exits.
    /// `--config` is refused then, because the running aeri has its settings already.
    Play {
        /// Files to play, directories to search for them, and `.m3u` or `.m3u8` playlists.
        #[arg(value_name = "PATH")]
        paths: Vec<PathBuf>,

        /// How the files are played through. The last one used is kept.
        #[arg(long, value_enum)]
        order: Option<Order>,

        /// Output volume, in decibels below full volume, such as -6. Above 0 is full volume.
        #[arg(long, allow_negative_numbers = true, value_parser = decibels, value_name = "DB")]
        volume: Option<f32>,

        /// Which `ReplayGain` value to apply. The last one chosen is kept; `album` until then.
        #[arg(long, value_enum)]
        replaygain: Option<Gain>,

        /// How each track is named when it starts, as a format such as `{artist} - {title}`.
        #[arg(long, value_name = "FORMAT")]
        format: Option<String>,
    },

    /// Add files to the end of the running aeri's queue. Nothing starts when it is stopped.
    ///
    /// The running aeri is `aeri-gui`, or `aeri play` on the same `--database`.
    Queue {
        /// Files, directories to search for them, and `.m3u` or `.m3u8` playlists.
        #[arg(value_name = "PATH", required = true)]
        paths: Vec<PathBuf>,
    },

    #[command(flatten)]
    Control(Control),

    /// Say what the running aeri is playing, how far into it, at what volume and in what order.
    ///
    /// The running aeri is `aeri-gui`, or `aeri play` on the same `--database`.
    Status {
        /// Print only the track, as a format such as `{artist} - {title}`, and nothing when it
        /// is stopped. The running aeri reads it with its own settings.
        #[arg(long, value_name = "FORMAT")]
        format: Option<String>,
    },

    /// Print the tracks of the library that a query matches, one to a line.
    Search {
        /// The query, quoted so the shell passes it as one argument: `"radiohead -live sort:date"`.
        #[arg(value_name = "QUERY", allow_hyphen_values = true)]
        query: String,

        /// How each track is printed, as a format. By default `[{artist} — ]{title}`.
        #[arg(long, value_name = "FORMAT")]
        format: Option<String>,
    },

    /// Edit the tags of the tracks of the library that a query matches. Shows what would change;
    /// nothing is written without `--write`.
    Tag {
        /// The query, quoted so the shell passes it as one argument; `""` is the whole library.
        #[arg(value_name = "QUERY", allow_hyphen_values = true)]
        query: String,

        #[command(flatten)]
        edits: Edits,

        /// Write the changes to the files.
        #[arg(long)]
        write: bool,

        /// Leave out the files that cannot be written, naming them, and go on with the rest.
        /// Without this, one such file stops them all.
        #[arg(long)]
        skip_unwritable: bool,
    },

    /// Rename the files of the tracks of the library that a query matches, each by the last part
    /// of the path a format gives it. Shows what would change; nothing is renamed without
    /// `--write`.
    ///
    /// The file stays in its folder and keeps its extension, and its track keeps its places in
    /// the playlists and the queue. No file is replaced.
    Rename {
        #[command(flatten)]
        files: Files,
    },

    /// Move the files of the tracks of the library that a query matches, each to the path a
    /// format gives it. Shows what would change; nothing is moved without `--write`.
    ///
    /// The path starts at the library folder the track is in, or at `--to`. A file keeps its
    /// extension, and its track keeps its places in the playlists and the queue. Folders are
    /// made as needed, and no file is replaced. To another disk, a file is copied and the
    /// original removed only once the copy is safe.
    ///
    /// Inside a library folder, a folder's other files, such as covers and logs, move with them
    /// when every audio file in it and below it moves and the subfolders keep their names;
    /// otherwise they stay, and the preview says so. One of them also stays, with the reason in
    /// the preview, when its destination is taken or it is a link or read-only; the tracks still
    /// move. Folders left empty are removed.
    ///
    /// On a disk that ignores case, a folder inside a library folder whose name differs from the
    /// format's only in case or Unicode form is renamed, when every audio file in it and below
    /// it is in the move and its tracks agree on the spelling. Otherwise it keeps its name, and
    /// the preview says why.
    Move {
        #[command(flatten)]
        files: Files,

        /// The folder to move under, in place of the library folder each track is in.
        #[arg(long, value_name = "DIR")]
        to: Option<PathBuf>,
    },

    /// Copy the files of the tracks of the library that a query matches, each to the path a
    /// format gives it under a folder. Shows what would change; nothing is copied without
    /// `--write`.
    ///
    /// The originals, and the playlists and the queue, stay as they are. A copy keeps the
    /// file's extension, modification time, permissions and attributes, as far as the disk
    /// holds them. Folders are made as needed, and no file is replaced. Only the chosen tracks
    /// are copied, not the covers beside them.
    Copy {
        #[command(flatten)]
        files: Files,

        /// The folder to copy under.
        #[arg(long, value_name = "DIR")]
        to: PathBuf,
    },

    /// Make converted copies, such as MP3s of FLACs, of the tracks of the library that a query
    /// matches, each at the path a format gives it under a folder. Shows what would change;
    /// nothing is made without `--write`.
    ///
    /// The originals, and the library's playlists and queue, stay as they are. A copy is given
    /// the original's tags; in the format's path, `{codec}` and the extension are the copy's.
    /// A file that is lossy or already in the profile's format is copied unchanged, as `copy`
    /// does, since encoding it again would gain nothing. As many files are converted or copied
    /// at once as half the processor's cores, and one that fails does not stop the rest. No
    /// file is replaced. Ctrl-C stops a conversion: finished copies stay, and the files left
    /// out are named.
    ///
    /// An outside program converts, and has to be installed: `ffmpeg` with the default
    /// profile, from your package manager (`brew install ffmpeg` on macOS). It is looked for on
    /// the `PATH`, then on macOS in `/opt/homebrew/bin` and `/usr/local/bin`. The `[convert]`
    /// section of `config.toml` holds the profiles, each an extension and a command.
    Convert {
        #[command(flatten)]
        files: Files,

        /// The folder to make the copies under.
        #[arg(long, value_name = "DIR")]
        to: PathBuf,

        /// The profile of `config.toml` to convert with, in place of its default one.
        #[arg(long, value_name = "NAME")]
        profile: Option<String>,
    },

    /// Move the files of the tracks of the library that a query matches to the system's Trash.
    /// Shows which files would go; nothing is moved without `--write`.
    ///
    /// A folder inside a library folder goes as one item, with everything in it, when every
    /// audio file in it and below it is matched, so that an album can be restored in one piece.
    /// A library folder never goes, and outside one only the matched files go.
    ///
    /// A query can name one of two copies by its path. The tracks keep their places in the
    /// playlists and the queue, missing until their files are put back and scanned; where a
    /// copy with the same audio and tags is kept, it takes them over. Nothing is ever deleted
    /// for good: a file that is read-only, a link, or changed since it was read is refused, as
    /// is one on a disk with no Trash.
    ///
    /// On Linux a file goes to the Trash your file manager shows, or to its own disk's, from
    /// which the file manager can restore it.
    Trash {
        /// Which tracks, as `aeri search` takes it.
        #[arg(value_name = "QUERY", allow_hyphen_values = true)]
        query: String,

        /// Move the files, in place of only showing them.
        #[arg(long)]
        write: bool,
    },

    /// Measure how loud the tracks and albums of the library that a query matches are, and show
    /// the `ReplayGain` values each track would get. Nothing is written without `--write`, and a
    /// later run measures again.
    ///
    /// Loudness is EBU R128, brought to -18 LUFS as `ReplayGain` 2.0 does, and the peak is the
    /// largest sample. A mono track is measured as heard from both speakers, and one too short or
    /// quiet to measure gets `0.00 dB`.
    ///
    /// An album is the tracks with the same `ALBUM` and `ALBUMARTIST`, ignoring case and accents;
    /// without an `ALBUMARTIST` they must also be in one folder, and a track without an `ALBUM`
    /// gets track values only. A matched track brings in its whole album. If one of its tracks
    /// cannot be measured, the album gets track values only and keeps what album values it had.
    ///
    /// A track outside an album is skipped when it has a track gain, and an album when all its
    /// tracks have all four values.
    Replaygain {
        /// The query, quoted so the shell passes it as one argument; `""` is the whole library.
        #[arg(value_name = "QUERY", allow_hyphen_values = true)]
        query: String,

        /// Measure what already has values too.
        #[arg(long)]
        again: bool,

        /// Measure only the matched tracks, and leave album values as they are.
        #[arg(long)]
        track_only: bool,

        /// Write the values to the files.
        #[arg(long)]
        write: bool,

        /// Leave out the files that cannot be written, naming them, and go on with the rest.
        /// Without this, one such file stops them all.
        #[arg(long)]
        skip_unwritable: bool,
    },

    /// Report what is wrong in the library. In the tags: missing fields, values aeri refuses to
    /// write, numbers above their totals, albums whose tracks disagree, and tracks held more than
    /// once, judged by their tags. In the library's folders: files and folders that cannot be
    /// read, files that are not FLAC or MP3 or are damaged, files whose tags aeri could not save,
    /// and copies a crashed write left. Nothing is changed.
    ///
    /// It reports the tags as the last scan read them, and reads every file in the folders.
    ///
    /// Exits with 0 when there is nothing to report, 1 when there is, and 2 when it could not do
    /// its work.
    Health,

    /// Make a playlist that a query fills and keeps current, and make it the one `play` plays.
    Autoplaylist {
        /// The playlist's name.
        #[arg(value_name = "NAME")]
        name: String,

        /// The query, quoted so the shell passes it as one argument.
        #[arg(value_name = "QUERY", allow_hyphen_values = true)]
        query: String,
    },

    /// Add a directory to the library, reading the tags of what is new or has changed, or with
    /// no directory scan every library folder again.
    ///
    /// A file that was moved or renamed is found again by its audio, whatever its tags now say,
    /// and its track keeps its places in the playlists and the queue. A doubtful match is left
    /// alone.
    ///
    /// A directory that is not in a library folder becomes one, in place of those inside it. A
    /// directory inside a library folder is scanned as that part of it, and no folder is added.
    ///
    /// A library folder that does not exist, or is empty though the library knows tracks under
    /// it, is not there, as when its disk is not mounted: its scan, or one of a directory that
    /// would take its place, fails and marks no track missing. Remove the folder to scan that
    /// directory without it.
    ///
    /// With no directory, each folder is scanned in turn and reported on a line of its own. One
    /// that fails does not stop the others, and aeri then exits with an error.
    Scan {
        /// The directory to scan.
        #[arg(value_name = "DIR")]
        directory: Option<PathBuf>,
    },

    /// List the library folders, each on a line of its own, in the order they were added.
    ///
    /// `aeri scan` adds one. They never overlap, so each track is under one folder at most.
    ///
    /// A folder whose last scan found it not there is marked "not there". When the output is not
    /// a terminal, standard output has the paths alone and the mark goes to standard error.
    Folders {
        #[command(subcommand)]
        change: Option<FoldersCommand>,
    },

    /// Put a copy of the database back, or with no copy list those there are. The database it
    /// replaces is kept among them.
    ///
    /// aeri must not have the database open. A copy that is damaged, made by a newer aeri, or not
    /// aeri's is refused. After restoring a copy from an older aeri, scan again to bring the
    /// tracks up to date.
    Restore {
        /// A name from the list, or the path of a copy.
        #[arg(value_name = "COPY")]
        copy: Option<PathBuf>,
    },

    /// Reconnect tracks whose files another program moved. A reconnected track takes the new
    /// path and keeps its places in the playlists and the queue. No file is touched.
    ///
    /// Without paths, list the tracks of the playlists and the queue that a scan would not
    /// reconnect by itself, each with the files it may be. Nothing changes without `--write`.
    ///
    /// With `OLD` and `NEW`, reconnect that one track to that file, whether listed or not.
    Reconnect {
        #[command(flatten)]
        named: Option<Named>,

        /// Reconnect each listed track that has one candidate, and name the others.
        #[arg(long, conflicts_with = "Named")]
        write: bool,
    },

    /// Make a playlist from an `.m3u` or `.m3u8` file, named after the file.
    Import {
        /// The playlist file.
        #[arg(value_name = "FILE")]
        file: PathBuf,
    },

    /// Write a playlist to an `.m3u8` file.
    Export {
        /// The playlist's name.
        #[arg(value_name = "PLAYLIST")]
        playlist: String,

        /// The file to write.
        #[arg(value_name = "FILE")]
        file: PathBuf,

        /// Replace the file if it exists.
        #[arg(long)]
        force: bool,
    },
}

impl Command {
    /// The code `aeri` exits with when the command cannot do its work. `health` has 1 for what
    /// it finds.
    pub(crate) fn failure(&self) -> ExitCode {
        match self {
            Self::Health => ExitCode::from(2),
            _ => ExitCode::FAILURE,
        }
    }
}

/// The files `rename`, `move` and `copy` act on, and how they are named.
#[derive(Debug, Args)]
pub(crate) struct Files {
    /// The query, quoted so the shell passes it as one argument; `""` is the whole library.
    #[arg(value_name = "QUERY", allow_hyphen_values = true)]
    pub(crate) query: String,

    /// The path, as a format in which a `/` makes a folder. By default `format` in the
    /// `[files]` section of the settings file. Quote it in single quotes.
    #[arg(long, value_name = "FORMAT")]
    pub(crate) format: Option<String>,

    /// Make the changes shown.
    #[arg(long)]
    pub(crate) write: bool,
}

/// What `tag` does to each matched track. Each flag can be repeated.
#[derive(Debug, Args)]
#[group(required = true, multiple = true)]
pub(crate) struct Edits {
    /// Give the field exactly this value. Repeat it to give several.
    #[arg(long, value_name = "FIELD=VALUE", value_parser = assignment)]
    set: Vec<(FieldName, Arc<str>)>,

    /// Append this value where the field does not have it.
    #[arg(long, value_name = "FIELD=VALUE", value_parser = assignment)]
    add: Vec<(FieldName, Arc<str>)>,

    /// Remove the field.
    #[arg(long, value_name = "FIELD", value_parser = removed)]
    remove: Vec<FieldName>,
}

impl Edits {
    /// One edit to a field, with all of its values in the order given.
    ///
    /// A field in two of `--set`, `--add` and `--remove` is an error: their order on the command
    /// line is not kept, so either reading would be a guess.
    pub(crate) fn into_tag_edits(self) -> Result<TagEdits> {
        let set = by_field(self.set);
        let add = by_field(self.add);
        let remove: BTreeSet<FieldName> = self.remove.into_iter().collect();
        let clash = set
            .keys()
            .filter(|field| add.contains_key(field))
            .map(|field| (field, "--set and --add"))
            .chain(
                set.keys()
                    .filter(|field| remove.contains(field))
                    .map(|field| (field, "--set and --remove")),
            )
            .chain(
                add.keys()
                    .filter(|field| remove.contains(field))
                    .map(|field| (field, "--add and --remove")),
            )
            .next();
        if let Some((field, flags)) = clash {
            bail!(
                "`{}` is in both {flags}; edit a field in only one way",
                field.as_str().escape_debug()
            );
        }
        let mut edits = TagEdits::default();
        for (field, values) in set {
            edits.set(field, values);
        }
        for (field, values) in add {
            edits.add(field, values);
        }
        for field in remove {
            edits.remove(field);
        }
        Ok(edits)
    }
}

fn by_field(pairs: Vec<(FieldName, Arc<str>)>) -> BTreeMap<FieldName, Vec<Arc<str>>> {
    let mut fields: BTreeMap<FieldName, Vec<Arc<str>>> = BTreeMap::new();
    for (field, value) in pairs {
        fields.entry(field).or_default().push(value);
    }
    fields
}

/// `FIELD=VALUE`, split at the first `=`, so that a value may hold one.
fn assignment(text: &str) -> Result<(FieldName, Arc<str>), String> {
    let (field, value) = text
        .split_once('=')
        .filter(|(field, _)| !field.trim().is_empty())
        .ok_or("write FIELD=VALUE, such as GENRE=Metal")?;
    if value.is_empty() {
        return Err("to remove the field, use --remove FIELD".to_owned());
    }
    Ok((FieldName::from(field.trim()), Arc::from(value)))
}

/// The field of a `--remove`.
fn removed(text: &str) -> Result<FieldName, &'static str> {
    let field = text.trim();
    if field.is_empty() {
        return Err("name the field to remove");
    }
    if field.contains('=') {
        return Err(
            "name only the field, such as GENRE; to keep some of its values, give them with --set",
        );
    }
    Ok(FieldName::from(field))
}

/// `--order`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Order {
    /// Each file once, in order.
    Default,
    /// The same file again and again.
    RepeatTrack,
    /// All the files, again and again.
    RepeatPlaylist,
    /// Every file once, in a random order, and again.
    Shuffle,
}

impl From<Order> for PlaybackOrder {
    fn from(order: Order) -> Self {
        match order {
            Order::Default => Self::Default,
            Order::RepeatTrack => Self::RepeatTrack,
            Order::RepeatPlaylist => Self::RepeatPlaylist,
            Order::Shuffle => Self::Shuffle,
        }
    }
}

/// `--replaygain`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Gain {
    /// Apply none.
    Off,
    /// Level each file alone.
    Track,
    /// Keep an album's balance.
    Album,
}

impl From<Gain> for ReplayGainMode {
    fn from(gain: Gain) -> Self {
        match gain {
            Gain::Off => Self::Off,
            Gain::Track => Self::Track,
            Gain::Album => Self::Album,
        }
    }
}

/// The time of `seek`: a sign and whole seconds, or a position as the clock shows it.
fn seek_to(text: &str) -> Result<Seek, String> {
    let step =
        |seconds, way: fn(Duration) -> Seek| number(seconds).map(Duration::from_secs).map(way);
    let seek = match text.split_at_checked(1) {
        Some(("+", seconds)) => step(seconds, Seek::Forward),
        Some(("-", seconds)) => step(seconds, Seek::Back),
        _ => position(text).map(Seek::To),
    };
    seek.ok_or_else(|| {
        format!(
            "`{text}` is not a time; write `+10` or `-10` seconds, or a position such as `1:30`"
        )
    })
}

/// `m:ss`, or `h:mm:ss`.
fn position(text: &str) -> Option<Duration> {
    // Minutes under an hour, and seconds, are two digits under 60.
    let sixtieth = |part: &str| {
        number(part)
            .filter(|_| part.len() == 2)
            .filter(|&value| value < 60)
    };
    let seconds = match *text.split(':').collect::<Vec<_>>() {
        [minutes, seconds] => number(minutes)?
            .checked_mul(60)?
            .checked_add(sixtieth(seconds)?)?,
        [hours, minutes, seconds] => number(hours)?
            .checked_mul(3600)?
            .checked_add(sixtieth(minutes)? * 60 + sixtieth(seconds)?)?,
        _ => return None,
    };
    Some(Duration::from_secs(seconds))
}

/// A number written with digits only: `str::parse` also takes a `+`.
fn number(text: &str) -> Option<u64> {
    text.bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| text.parse().ok())
        .flatten()
}

/// The value of `volume`.
fn volume_change(text: &str) -> Result<VolumeChange, String> {
    let refused =
        || format!("`{text}` is not a volume; write decibels such as `-6`, or `up` or `down`");
    Ok(match text {
        "up" => VolumeChange::Up,
        "down" => VolumeChange::Down,
        // `+6` reads as a step up, and as a level it would be full volume.
        _ if text.starts_with('+') => return Err(refused()),
        _ => VolumeChange::To(Volume::from_db(decibels(text).map_err(|_| refused())?)),
    })
}

fn decibels(text: &str) -> Result<f32, String> {
    text.parse::<f32>()
        .ok()
        .filter(|db| db.is_finite())
        .ok_or_else(|| format!("`{text}` is not a number of decibels"))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    type Parsed = (Vec<PathBuf>, Option<Order>, Option<f32>, Option<Gain>);

    fn play(arguments: &[&str]) -> Result<Parsed, clap::Error> {
        let mut line = vec!["aeri", "play"];
        line.extend(arguments);
        Cli::try_parse_from(line).map(|cli| match cli.command {
            Command::Play {
                paths,
                order,
                volume,
                replaygain,
                ..
            } => (paths, order, volume, replaygain),
            other => panic!("not play: {other:?}"),
        })
    }

    #[test]
    fn several_paths_and_no_flags_use_the_defaults() {
        let (paths, order, volume, gain) = play(&["a.flac", "dir", "list.m3u"]).expect("parses");

        assert_eq!(
            paths,
            [
                PathBuf::from("a.flac"),
                PathBuf::from("dir"),
                PathBuf::from("list.m3u")
            ]
        );
        assert_eq!(order, None);
        assert_eq!(volume, None);
        assert_eq!(gain, None);
    }

    #[test]
    fn every_order_is_spelled_as_its_variant() {
        for (name, expected) in [
            ("default", Order::Default),
            ("repeat-track", Order::RepeatTrack),
            ("repeat-playlist", Order::RepeatPlaylist),
            ("shuffle", Order::Shuffle),
        ] {
            let (_, order, _, _) = play(&["--order", name, "a.flac"]).expect("parses");
            assert_eq!(order, Some(expected), "{name}");
        }
    }

    #[test]
    fn every_replaygain_mode_is_spelled_as_its_variant() {
        for (name, expected) in [
            ("off", Gain::Off),
            ("track", Gain::Track),
            ("album", Gain::Album),
        ] {
            let (_, _, _, gain) = play(&["--replaygain", name, "a.flac"]).expect("parses");
            assert_eq!(gain, Some(expected), "{name}");
        }
    }

    #[test]
    fn the_flags_map_onto_the_players_types() {
        assert_eq!(PlaybackOrder::from(Order::Default), PlaybackOrder::Default);
        assert_eq!(
            PlaybackOrder::from(Order::RepeatTrack),
            PlaybackOrder::RepeatTrack
        );
        assert_eq!(
            PlaybackOrder::from(Order::RepeatPlaylist),
            PlaybackOrder::RepeatPlaylist
        );
        assert_eq!(PlaybackOrder::from(Order::Shuffle), PlaybackOrder::Shuffle);
        assert_eq!(ReplayGainMode::from(Gain::Off), ReplayGainMode::Off);
        assert_eq!(ReplayGainMode::from(Gain::Track), ReplayGainMode::Track);
        assert_eq!(ReplayGainMode::from(Gain::Album), ReplayGainMode::Album);
    }

    #[test]
    fn a_negative_volume_is_a_value_not_a_flag() {
        let (paths, _, volume, _) = play(&["--volume", "-6.5", "a.flac"]).expect("parses");

        assert_eq!(volume, Some(-6.5));
        assert_eq!(paths, [PathBuf::from("a.flac")]);
        assert_eq!(
            play(&["--volume=-3", "a.flac"]).expect("parses").2,
            Some(-3.0)
        );
    }

    #[test]
    fn a_volume_that_is_not_a_finite_number_is_refused() {
        for bad in ["loud", "nan", "inf", ""] {
            let error = play(&["--volume", bad, "a.flac"]).expect_err(bad);
            assert!(error.to_string().contains("decibels"), "{bad}: {error}");
        }
        assert!(play(&["--volume=-inf", "a.flac"]).is_err());
    }

    fn control(line: &[&str]) -> Result<RemoteCommand, clap::Error> {
        parsed(line).map(|cli| match cli.command {
            Command::Control(control) => control.into(),
            other => panic!("not for a running aeri: {other:?}"),
        })
    }

    #[test]
    fn seek_takes_a_step_either_way_or_a_position() {
        let secs = Duration::from_secs;
        for (text, seek) in [
            ("+10", Seek::Forward(secs(10))),
            ("-10", Seek::Back(secs(10))),
            ("1:30", Seek::To(secs(90))),
            ("0:05", Seek::To(secs(5))),
            ("75:00", Seek::To(secs(4500))),
            ("1:02:03", Seek::To(secs(3723))),
        ] {
            let said = control(&["seek", text]).expect(text);
            assert_eq!(said, RemoteCommand::Seek(seek), "{text}");
        }
    }

    #[test]
    fn a_seek_that_is_no_time_is_refused_with_an_example() {
        for bad in [
            "10",
            "1:5",
            "1:75",
            "1:60:00",
            "++10",
            "+-10",
            "+1:30",
            "-x",
            "soon",
            "",
            "1:2:3:4",
            "+1.5",
            "99999999999999999999:00",
        ] {
            let error = control(&["seek", bad]).expect_err(bad).to_string();
            assert!(error.contains("`+10` or `-10`"), "{bad}: {error}");
            assert!(error.contains("`1:30`"), "{bad}: {error}");
        }
    }

    #[test]
    fn volume_takes_decibels_or_a_step() {
        for (text, change) in [
            ("-6", VolumeChange::To(Volume::from_db(-6.0))),
            ("-6.5", VolumeChange::To(Volume::from_db(-6.5))),
            ("0", VolumeChange::To(Volume::UNITY)),
            ("up", VolumeChange::Up),
            ("down", VolumeChange::Down),
        ] {
            let said = control(&["volume", text]).expect(text);
            assert_eq!(said, RemoteCommand::Volume(change), "{text}");
        }
    }

    #[test]
    fn a_volume_command_that_is_no_volume_is_refused_with_an_example() {
        for bad in ["loud", "+6", "nan", "-inf", "", "-x"] {
            let error = control(&["volume", bad]).expect_err(bad).to_string();
            assert!(error.contains("`-6`"), "{bad}: {error}");
            assert!(error.contains("`up` or `down`"), "{bad}: {error}");
        }
    }

    #[test]
    fn order_takes_the_values_of_the_order_flag() {
        for (name, order) in [
            ("default", PlaybackOrder::Default),
            ("repeat-track", PlaybackOrder::RepeatTrack),
            ("repeat-playlist", PlaybackOrder::RepeatPlaylist),
            ("shuffle", PlaybackOrder::Shuffle),
        ] {
            let said = control(&["order", name]).expect(name);
            assert_eq!(said, RemoteCommand::Order(order), "{name}");
        }
        assert!(control(&["order", "backwards"]).is_err());
    }

    #[test]
    fn playing_with_no_paths_carries_on_the_last_session() {
        let (paths, ..) = play(&[]).expect("no path is needed");

        assert_eq!(paths, Vec::<PathBuf>::new());
    }

    fn parsed(arguments: &[&str]) -> Result<Cli, clap::Error> {
        let mut line = vec!["aeri"];
        line.extend(arguments);
        Cli::try_parse_from(line)
    }

    #[test]
    fn the_config_flag_comes_before_or_after_the_command() {
        for line in [
            ["--config", "/x/config.toml", "scan", "/music"],
            ["scan", "/music", "--config", "/x/config.toml"],
        ] {
            let cli = parsed(&line).expect("parses");

            assert_eq!(
                cli.config,
                Some(PathBuf::from("/x/config.toml")),
                "{line:?}"
            );
        }
        assert_eq!(parsed(&["scan", "/music"]).expect("parses").config, None);
    }

    #[test]
    fn the_database_flag_comes_before_or_after_the_command() {
        for line in [
            ["--database", "/x/lib.db", "scan", "/music"],
            ["scan", "/music", "--database", "/x/lib.db"],
        ] {
            let cli = parsed(&line).expect("parses");

            assert_eq!(cli.database, Some(PathBuf::from("/x/lib.db")), "{line:?}");
        }
        assert_eq!(parsed(&["scan", "/music"]).expect("parses").database, None);
    }

    #[test]
    fn scan_import_and_export_take_their_arguments() {
        let scan = parsed(&["scan", "/music"]).expect("parses");
        assert!(
            matches!(scan.command, Command::Scan { directory: Some(directory) } if directory == Path::new("/music"))
        );
        let every = parsed(&["scan"]).expect("parses");
        assert!(matches!(every.command, Command::Scan { directory: None }));

        let import = parsed(&["import", "a.m3u8"]).expect("parses");
        assert!(matches!(import.command, Command::Import { file } if file == Path::new("a.m3u8")));

        let export = parsed(&["export", "My List", "out.m3u8", "--force"]).expect("parses");
        assert!(matches!(
            export.command,
            Command::Export { playlist, file, force: true }
                if playlist == "My List" && file == Path::new("out.m3u8")
        ));
        let plain = parsed(&["export", "x", "y.m3u8"]).expect("parses");
        assert!(matches!(
            plain.command,
            Command::Export { force: false, .. }
        ));
    }

    #[test]
    fn a_command_missing_its_arguments_is_a_usage_error() {
        for line in [&["import"][..], &["export", "x"], &[]] {
            assert!(parsed(line).is_err(), "{line:?}");
        }
    }

    #[test]
    fn search_and_autoplaylist_take_a_query_and_search_and_play_a_format() {
        let search = parsed(&["search", "a b", "--format", "{title}"]).expect("parses");
        assert!(matches!(
            search.command,
            Command::Search { query, format: Some(format) } if query == "a b" && format == "{title}"
        ));
        let auto = parsed(&["autoplaylist", "Mine", "artist:x"]).expect("parses");
        assert!(matches!(
            auto.command,
            Command::Autoplaylist { name, query } if name == "Mine" && query == "artist:x"
        ));
        let play = parsed(&["play", "--format", "{title}", "a.flac"]).expect("parses");
        assert!(matches!(
            play.command,
            Command::Play { format: Some(format), .. } if format == "{title}"
        ));
        assert!(parsed(&["search"]).is_err());
        assert!(parsed(&["autoplaylist", "only-a-name"]).is_err());
    }

    #[test]
    fn tag_takes_repeated_edits_and_splits_each_at_its_first_equals_sign() {
        let cli = parsed(&[
            "tag", "q", "--set", "A=b=c", "--set", " a = d ", "--add", "G=-x", "--remove", " M ",
            "--write",
        ])
        .expect("parses");

        let Command::Tag {
            query,
            edits,
            write,
            skip_unwritable,
        } = cli.command
        else {
            panic!("not tag");
        };
        assert_eq!(query, "q");
        assert!(write);
        assert!(!skip_unwritable);
        assert_eq!(edits.set, [pair("A", "b=c"), pair("A", " d ")]);
        assert_eq!(edits.add, [pair("G", "-x")]);
        assert_eq!(edits.remove, [FieldName::from("M")]);
    }

    fn pair(field: &str, value: &str) -> (FieldName, Arc<str>) {
        (FieldName::from(field), Arc::from(value))
    }

    fn tag_edits(arguments: &[&str]) -> Result<TagEdits> {
        let mut line = vec!["tag", ""];
        line.extend(arguments);
        match parsed(&line).expect("parses").command {
            Command::Tag { edits, .. } => edits.into_tag_edits(),
            other => panic!("not tag: {other:?}"),
        }
    }

    #[test]
    fn a_field_given_several_times_gets_every_value_in_order() {
        let edits = tag_edits(&[
            "--set", "genre=b", "--set", "GENRE=a", "--add", "mood=c", "--add", "Mood=d",
            "--remove", "x", "--remove", "X",
        ])
        .expect("each field has one kind of edit");

        let mut expected = TagEdits::default();
        expected.set("GENRE".into(), vec!["b".into(), "a".into()]);
        expected.add("MOOD".into(), vec!["c".into(), "d".into()]);
        expected.remove("X".into());
        assert_eq!(edits, expected);
    }

    #[test]
    fn one_field_in_two_kinds_of_edit_is_refused_and_named() {
        for (arguments, kinds) in [
            (["--set", "A=b", "--add", "a=c"], "--set and --add"),
            (["--set", "A=b", "--remove", "a"], "--set and --remove"),
            (["--add", "A=b", "--remove", "a"], "--add and --remove"),
        ] {
            let error = tag_edits(&arguments).expect_err(kinds);

            assert_eq!(
                error.to_string(),
                format!("`A` is in both {kinds}; edit a field in only one way")
            );
        }
    }

    #[test]
    fn an_edit_that_cannot_be_read_is_a_usage_error_saying_what_to_write() {
        for (arguments, needle) in [
            (
                &[][..],
                "--set <FIELD=VALUE>|--add <FIELD=VALUE>|--remove <FIELD>",
            ),
            (&["--set", "nope"], "write FIELD=VALUE"),
            (&["--set", " =x"], "write FIELD=VALUE"),
            (&["--add", "A="], "to remove the field, use --remove FIELD"),
            (&["--remove", " "], "name the field to remove"),
            (&["--remove", "GENRE=Metal"], "name only the field"),
        ] {
            let mut line = vec!["tag", ""];
            line.extend(arguments);

            let error = parsed(&line).expect_err(needle);

            assert_eq!(error.exit_code(), 2, "{arguments:?}");
            assert!(error.to_string().contains(needle), "{arguments:?}: {error}");
        }
    }

    /// The query of a command that takes one.
    fn query_of(command: Command) -> String {
        match command {
            Command::Search { query, .. }
            | Command::Tag { query, .. }
            | Command::Replaygain { query, .. }
            | Command::Trash { query, .. }
            | Command::Autoplaylist { query, .. }
            | Command::Rename {
                files: Files { query, .. },
            }
            | Command::Move {
                files: Files { query, .. },
                ..
            }
            | Command::Copy {
                files: Files { query, .. },
                ..
            }
            | Command::Convert {
                files: Files { query, .. },
                ..
            } => query,
            other => panic!("takes no query: {other:?}"),
        }
    }

    /// Each command that takes a query, up to the query, then an option it may be followed by.
    const QUERIED: [(&[&str], &str); 9] = [
        (&["trash"], "--write"),
        (&["search"], "--format=x"),
        (&["tag", "--remove", "MOOD"], "--write"),
        (&["replaygain"], "--write"),
        (&["autoplaylist", "name"], "--config=x"),
        (&["rename"], "--write"),
        (&["move"], "--write"),
        (&["copy", "--to", "/music"], "--write"),
        (&["convert", "--to", "/music"], "--write"),
    ];

    #[test]
    fn every_command_with_a_query_takes_one_that_starts_with_a_dash() {
        for (command, option) in QUERIED {
            for query in ["-has:last_played", "-live", "-(a b)", "-live sort:date"] {
                for line in [
                    [command, &[query, option]].concat(),
                    [command, &[option, query]].concat(),
                    [command, &[option, "--", query]].concat(),
                ] {
                    let cli = parsed(&line).unwrap_or_else(|error| panic!("{line:?}: {error}"));

                    assert_eq!(query_of(cli.command), query, "{line:?}");
                }
            }
        }
    }

    #[test]
    fn every_command_with_a_query_still_has_its_help() {
        for (command, _) in QUERIED {
            for help in ["-h", "--help"] {
                let line = [command, &[help]].concat();

                let error = parsed(&line).expect_err("help is not a query");

                assert_eq!(
                    error.kind(),
                    clap::error::ErrorKind::DisplayHelp,
                    "{line:?}"
                );
            }
        }
    }

    #[test]
    fn a_query_that_starts_with_a_dash_may_follow_two_dashes() {
        let cli = parsed(&["tag", "--remove", "MOOD", "--", "-live"]).expect("parses");

        assert!(matches!(
            cli.command,
            Command::Tag { query, write: false, .. } if query == "-live"
        ));
    }

    #[test]
    fn an_unknown_order_is_refused() {
        assert!(play(&["--order", "sideways", "a.flac"]).is_err());
    }
}
