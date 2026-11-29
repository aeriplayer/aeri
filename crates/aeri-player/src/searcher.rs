//! The thread that runs autoplaylist queries, so that the player thread never searches the
//! library (ADR 0045).

use std::io;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};

use aeri_core::Track;
use aeri_library::Snapshot;
use aeri_script::{Query, search};
use tokio::sync::mpsc;

use crate::ids::PlaylistId;
use crate::message::Message;

/// A query to run over a snapshot, for one playlist.
#[derive(Debug)]
pub(crate) struct Request {
    pub(crate) playlist: PlaylistId,
    /// Which request this is for its playlist: the player applies only the newest answer.
    pub(crate) version: u64,
    pub(crate) query: Query,
    pub(crate) snapshot: Arc<Snapshot>,
}

/// What a request found.
#[derive(Debug)]
pub(crate) struct Found {
    pub(crate) playlist: PlaylistId,
    pub(crate) version: u64,
    pub(crate) tracks: Vec<Arc<Track>>,
}

/// A thread that answers [`Request`]s on the player's inbox. Dropping it waits for the search it
/// is running.
#[derive(Debug)]
pub(crate) struct Searcher {
    requests: Option<Sender<Request>>,
    thread: Option<JoinHandle<()>>,
}

impl Searcher {
    /// Starts the thread; its answers go to `inbox` as [`Message::Searched`].
    pub(crate) fn spawn(inbox: mpsc::UnboundedSender<Message>) -> io::Result<Self> {
        let (requests, receiver) = channel();
        let thread = thread::Builder::new()
            .name("aeri-player-search".into())
            .spawn(move || run(&receiver, &inbox))?;
        Ok(Self {
            requests: Some(requests),
            thread: Some(thread),
        })
    }

    /// Queues `request`. `false` when the thread has stopped, which only a panic in it does.
    pub(crate) fn request(&self, request: Request) -> bool {
        self.requests
            .as_ref()
            .is_some_and(|requests| requests.send(request).is_ok())
    }
}

impl Drop for Searcher {
    fn drop(&mut self) {
        self.requests = None;
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("the player's search thread panicked");
        }
    }
}

fn run(requests: &Receiver<Request>, inbox: &mpsc::UnboundedSender<Message>) {
    while let Ok(first) = requests.recv() {
        for request in newest_per_playlist(first, requests) {
            let tracks = search(&request.query, request.snapshot.tracks());
            let found = Found {
                playlist: request.playlist,
                version: request.version,
                tracks,
            };
            if inbox.send(Message::Searched(found)).is_err() {
                return;
            }
        }
    }
}

/// `first` and every request already waiting, with only the newest of each playlist's: an older
/// one would be answered and then ignored.
fn newest_per_playlist(first: Request, waiting: &Receiver<Request>) -> Vec<Request> {
    let mut kept = vec![first];
    while let Ok(next) = waiting.try_recv() {
        match kept.iter_mut().find(|held| held.playlist == next.playlist) {
            Some(held) => *held = next,
            None => kept.push(next),
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::Ids;

    fn request(playlist: PlaylistId, version: u64) -> Request {
        let (publisher, _) = tokio::sync::watch::channel(Arc::new(Snapshot::default()));
        let snapshot = Arc::clone(&publisher.borrow());
        Request {
            playlist,
            version,
            query: Query::parse("", &aeri_script::Fallbacks::default()).expect("parses"),
            snapshot,
        }
    }

    #[test]
    fn only_the_newest_request_for_each_playlist_is_kept() {
        let mut ids = Ids::new();
        let (one, two) = (ids.next_playlist(), ids.next_playlist());
        let (sender, receiver) = channel();
        for (playlist, version) in [(one, 1), (two, 2), (one, 3), (one, 4)] {
            sender.send(request(playlist, version)).expect("open");
        }
        let first = receiver.recv().expect("one is waiting");

        let kept = newest_per_playlist(first, &receiver);

        let versions: Vec<(PlaylistId, u64)> =
            kept.iter().map(|r| (r.playlist, r.version)).collect();
        assert_eq!(versions, [(one, 4), (two, 2)]);
    }

    #[test]
    fn a_request_is_answered_on_the_inbox_and_dropping_the_searcher_ends_the_thread() {
        let (inbox, mut answers) = mpsc::unbounded_channel();
        let searcher = Searcher::spawn(inbox).expect("the thread starts");
        let playlist = Ids::new().next_playlist();

        assert!(searcher.request(request(playlist, 7)));
        drop(searcher);

        match answers.try_recv() {
            Ok(Message::Searched(found)) => {
                assert_eq!((found.playlist, found.version), (playlist, 7));
                assert_eq!(found.tracks.len(), 0);
            }
            other => panic!("{other:?}"),
        }
    }
}
