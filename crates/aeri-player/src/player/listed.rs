//! A job of this crate's own, as its actor is told of it.

use aeri_core::{Job, JobId};
use tokio::sync::mpsc;

use crate::message::Message;

/// Lists a job for as long as it lives: dropped by returning or by a panic alike.
pub(super) struct Listed {
    inbox: mpsc::UnboundedSender<Message>,
    id: JobId,
}

impl Listed {
    pub(super) fn new(inbox: mpsc::UnboundedSender<Message>, job: Job) -> Self {
        let listed = Self { inbox, id: job.id };
        listed.tell(Message::JobRunning(job));
        listed
    }

    /// The job finished with one more file.
    pub(super) fn advance(&self) {
        self.tell(Message::JobAdvanced(self.id));
    }

    fn tell(&self, message: Message) {
        if self.inbox.send(message).is_err() {
            tracing::debug!("the player thread had already exited");
        }
    }
}

impl Drop for Listed {
    fn drop(&mut self) {
        self.tell(Message::JobEnded(self.id));
    }
}
