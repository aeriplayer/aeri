//! Sleeps until the first of several things happens, on a thread that has no runtime.

use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::Instant;

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Calls `poll` on this thread, parking between calls until its waker fires, until it is ready
/// or `deadline` has passed; `None` for the latter.
///
/// Correct for futures that wake without a runtime, such as `tokio::sync` channels.
pub(crate) fn block_on_until<T>(
    deadline: Option<Instant>,
    mut poll: impl FnMut(&mut Context<'_>) -> Poll<T>,
) -> Option<T> {
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let mut context = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(output) = poll(&mut context) {
            return Some(output);
        }
        match deadline {
            None => thread::park(),
            Some(deadline) => {
                let left = deadline.checked_duration_since(Instant::now())?;
                thread::park_timeout(left);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future as _;
    use std::pin::pin;
    use std::time::Duration;

    use tokio::sync::oneshot;

    use super::*;

    #[test]
    fn a_wake_from_another_thread_ends_the_wait() {
        let (send, receive) = oneshot::channel();
        let sender = thread::Builder::new()
            .name("test-sender".into())
            .spawn(move || {
                thread::sleep(Duration::from_millis(20));
                send.send("done").expect("the receiver is waiting");
            })
            .expect("the thread starts");
        let mut receive = pin!(receive);

        let received = block_on_until(None, |context| receive.as_mut().poll(context));

        assert_eq!(received, Some(Ok("done")));
        sender.join().expect("the sender did not panic");
    }

    #[test]
    fn the_wait_ends_at_the_deadline() {
        let deadline = Instant::now() + Duration::from_millis(20);

        let nothing = block_on_until(Some(deadline), |_| Poll::<()>::Pending);

        assert_eq!(nothing, None);
        assert!(Instant::now() >= deadline);
    }
}
