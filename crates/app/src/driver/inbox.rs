//! The queue of commands, looked at also while the driver works.
use std::collections::VecDeque;
use tokio::sync::mpsc;

/// Commands taken in during one piece of work; the others wait in the queue.
const EARLY: usize = 256;

pub(super) struct Inbox<'a, T> {
    commands: &'a mut mpsc::Receiver<T>,
    /// Taken in during a piece of work, to be served in order after it.
    early: VecDeque<T>,
}

impl<'a, T> Inbox<'a, T> {
    pub(super) fn new(commands: &'a mut mpsc::Receiver<T>) -> Self {
        Self {
            commands,
            early: VecDeque::new(),
        }
    }

    /// The next command; None once the queue is closed and empty.
    pub(super) async fn next(&mut self) -> Option<T> {
        match self.early.pop_front() {
            Some(command) => Some(command),
            None => self.commands.recv().await,
        }
    }

    /// Carries `work` to its end. `hurry` is called once, when a command that
    /// is `wanted` waits for it, or when the window has gone.
    pub(super) async fn during<F: Future>(
        &mut self,
        work: F,
        wanted: impl Fn(&T) -> bool,
        hurry: impl FnOnce(),
    ) -> F::Output {
        let mut work = std::pin::pin!(work);
        let mut waited_for = self.early.iter().any(&wanted);
        while !waited_for && self.early.len() < EARLY {
            tokio::select! {
                biased;
                done = &mut work => return done,
                command = self.commands.recv() => match command {
                    Some(command) => {
                        waited_for = wanted(&command);
                        self.early.push_back(command);
                    }
                    None => waited_for = true,
                },
            }
        }
        if waited_for {
            hurry();
        }
        work.await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::time::Duration;

    const STEP: Duration = Duration::from_millis(50);

    /// Only a wanted command hurries the work, which ends all the same, and
    /// the commands are then served in the order they came.
    #[tokio::test]
    async fn only_a_wanted_command_hurries_the_work() {
        for (sent, expected) in [(vec![1, 2, 3], false), (vec![1, 10, 2], true)] {
            let (sender, mut commands) = mpsc::channel(8);
            let mut inbox = Inbox::new(&mut commands);
            let hurried = Cell::new(false);
            let work = async {
                for command in &sent {
                    sender.send(*command).await.unwrap();
                }
                tokio::time::sleep(STEP).await;
                "done"
            };
            let done = inbox.during(work, |command| *command >= 10, || hurried.set(true));
            assert_eq!(done.await, "done");
            assert_eq!(hurried.get(), expected);
            for command in &sent {
                assert_eq!(inbox.next().await, Some(*command));
            }
        }
    }

    #[tokio::test]
    async fn a_window_that_goes_away_hurries_the_work() {
        let (sender, mut commands) = mpsc::channel::<u8>(8);
        let mut inbox = Inbox::new(&mut commands);
        drop(sender);
        let hurried = Cell::new(false);
        let work = tokio::time::sleep(STEP);
        inbox.during(work, |_| false, || hurried.set(true)).await;
        assert!(hurried.get());
        assert_eq!(inbox.next().await, None);
    }
}
