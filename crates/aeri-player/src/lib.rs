//! Playlists, the queue, and playback order, and the [`Player`] handle that frontends use.
//!
//! [`Player::change_setting`] is how a frontend changes `config.toml`.
//!
//! [`Player`] is a cloneable handle to one thread that owns a [`Sequence`], which decides what
//! plays after what, and the playback engine, whose slot it keeps filled
//!. Frontends depend on this crate and on nothing beneath it.
//!
//! [`tag_findings`] reports what is wrong in the tags of a library snapshot, duplicates included, and [`Player::check_files`] what is wrong on disk.
//!
//! What the tag editor decides is here too, as pure code, so that both frontends decide it
//! alike: a [`TagSelection`] says what each field of some files holds, and turns [`TagEdits`]
//! into a [`ChangeSet`]. So is what a `ReplayGain` scan measures and changes: a
//! [`ReplayGainPlan`], and the [`ReplayGainReport`] that
//! [`Player::measure_replay_gain`] answers it with.
//!
//! A [`Listener`] does for another `aeri` command, sent with [`send_command`], what a frontend
//! would ask of the [`Player`]. [`Player::play_paths`] opens the files a user names, and
//! [`open_or_hand_over`] is how a second aeri gives them to the one already running.
//!
//! The player also owns the library and keeps its playlists, queue and state in it
//!.
//!
//! The `test-util` feature adds [`Player::with_fake_sink`],
//! [`Player::with_fake_sink_and_settings`], [`Player::with_fake_sink_and_devices`],
//! [`Player::with_fake_sink_opening`] and [`Player::append_tracks`], and re-exports the fake sink
//! they take, so frontends can test against a real player. It is for dev-dependencies
//! only.

mod actor;
mod album;
mod block_on;
mod config_file;
mod error;
mod file_plan;
mod folder_case;
mod folder_plan;
mod health;
mod ids;
mod locations;
mod lock;
mod m3u;
mod message;
mod paths;
mod persist;
mod player;
mod playlist;
mod plays;
mod remote;
mod replay_gain;
mod restore;
mod searcher;
mod sequence;
mod settings;
mod shuffle;
mod signals;
mod state;
mod tag_edit;
mod trash_plan;
mod volume;

pub use aeri_analysis::{MeasureError, ScanError};
pub use aeri_core::{
    Change, ChangeSet, Codec, Converter, ConverterError, FileChange, FileStamp, FolderNote, Job,
    JobId, JobKind, KeepReason, PlaybackOrder, StayReason, StayingFile, Stopper,
};
pub use aeri_engine::{Device, DeviceId, Devices};
#[cfg(feature = "test-util")]
pub use aeri_engine::{DeviceWatch, FakeDecoder, FakeSink, FakeSinkObserver, Opened, open_file};
#[cfg(feature = "test-util")]
pub use aeri_library::on_read_under;
pub use aeri_library::{
    Applied, ApplyError, ApplyReport, BackupCopy, CheckReport, Checked, Contents, CopyFault,
    CopyReason, Cover, CoverError, CoverFormat, DoubtfulMatch, Failed, FileProblem, LibraryError,
    Normalization, OtherTag, RestoreError, Restored, ScanReport, Snapshot, StreamChange,
    TagProblem, TagsError, TrackId, WriteError, copies,
};
pub use aeri_script::{EmptyName, Fallbacks, Format, Query};
pub use config_file::{ConfigEditError, ConfigFile, ConfigFileError};
pub use error::{PlayerError, SequenceError};
pub use file_plan::{FileAction, FilePlan, PlaceError, Unplaced};
pub use health::{AlbumField, Finding, FindingKind, HealthReport, tag_findings};
pub use ids::{EntryId, Item, PlaylistId, Position, QueueId, Queued, Upcoming};
pub use locations::{
    LocationError, default_database, default_log, default_settings, prepare_database,
};
pub use m3u::{M3u, M3uExport, SkipReason, SkippedLine, parse_m3u, write_m3u};
pub use paths::{
    LeftOut, OpenPathsError, Opening, PathKind, PathRead, ReadPathsError, files_to_open,
    is_playlist, read_paths,
};
pub use player::{Exported, Imported, Modes, OpenTurn, Player, PlayerConfig};
pub use playlist::{Entry, Playlist};
pub use remote::{
    BadRequest, BringForward, Front, HandOverError, Heard, ListenError, Listener, Reached,
    RemoteCommand, RemoteError, RemoteOpened, RemotePlay, RemoteRequest, RemoteStatus,
    VolumeChange, open_or_hand_over, read_request, remote_bring_forward, remote_play, remote_queue,
    remote_reach, remote_status, send_command,
};
pub use replay_gain::{
    Album, AlbumBy, ReplayGainOptions, ReplayGainPlan, ReplayGainReport, Unmeasured,
    UnmeasuredError,
};
pub use restore::restore;
pub use sequence::Sequence;
pub use settings::{ConvertSettings, Settings, SettingsChange, SettingsError, SettingsState};
pub use signals::{hangup_ignored, interrupt_ignored};
pub use state::{PlayerState, ResumePoint, Seek, place};
pub use tag_edit::{FieldState, TagEdits, TagSelection, UnplannableError};
pub use volume::{VOLUME_STEP_DB, step_volume};
