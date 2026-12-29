//! One setup check at a time.
//!
//! The setup screen asks again every few seconds, and a driver that hangs
//! never lets a check end. Each call would then block one more thread, so
//! calls wait for the check that is already running instead.

use super::SetupStatus;
use parking_lot::Mutex;
use std::sync::Arc;
use tokio::sync::watch;

#[derive(Clone, Default)]
pub struct SharedCheck(Arc<Mutex<Checks>>);

#[derive(Default)]
struct Checks {
    /// How often this computer was changed, by installing a driver
    changes: u64,
    running: Option<Running>,
}

#[derive(Clone)]
struct Running {
    /// `Checks::changes` when it began
    changes: u64,
    answer: watch::Receiver<Option<SetupStatus>>,
}

/// Makes room for the next check, even if this one panics.
struct RemoveWhenDone(SharedCheck);

impl Drop for RemoveWhenDone {
    fn drop(&mut self) {
        self.0 .0.lock().running = None;
    }
}

impl SharedCheck {
    /// A check that is running now may have seen the old driver. Calls from
    /// now on wait for the next one.
    pub fn computer_changed(&self) {
        self.0.lock().changes += 1;
    }

    /// Runs `check` on a thread of its own, or waits for the running one.
    pub async fn status(
        &self,
        check: impl Fn() -> SetupStatus + Clone + Send + 'static,
    ) -> Result<SetupStatus, String> {
        let wanted = self.0.lock().changes;
        loop {
            let mut running = self.running_or_start(&check);
            let answer = running.answer.wait_for(Option::is_some).await;
            let answer = answer.map(|status| (*status).clone());
            if running.changes >= wanted {
                return answer
                    .ok()
                    .flatten()
                    .ok_or_else(|| "Could not check the setup.".to_string());
            }
        }
    }

    fn running_or_start(
        &self,
        check: &(impl Fn() -> SetupStatus + Clone + Send + 'static),
    ) -> Running {
        let mut checks = self.0.lock();
        if let Some(running) = &checks.running {
            return running.clone();
        }
        let (send, answer) = watch::channel(None);
        let running = Running {
            changes: checks.changes,
            answer,
        };
        checks.running = Some(running.clone());
        let (check, done) = (check.clone(), RemoveWhenDone(self.clone()));
        tokio::task::spawn_blocking(move || {
            // In this order, so that a panic also makes room first.
            let send = send;
            let done = done;
            let status = check();
            // Before the answer, so that whoever gets it can ask again.
            drop(done);
            send.send_replace(Some(status));
        });
        running
    }
}

#[cfg(test)]
mod tests {
    use super::super::{evaluate, Probe};
    use super::*;
    use crate::hal::library_search::LoadFailure;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    /// Says which check it is from, in the driver version.
    fn answer(number: u32) -> SetupStatus {
        let mut status = evaluate(&Probe {
            platform: "macos",
            os_major: Some(15),
            arch: "aarch64",
            library: Err(LoadFailure { rejected: vec![] }),
            driver_installed: None,
            driver_version: None,
            usb_adapters: vec![],
            interfaces: vec![],
            own_interfaces: vec![],
            restart_required: false,
            setup_finished: false,
        });
        status.driver.version = Some(number.to_string());
        status
    }

    /// Checks that hang until `release` sends something, once for each.
    struct Hanging {
        shared: SharedCheck,
        started: Arc<AtomicU32>,
        release: mpsc::Sender<()>,
        released: Arc<Mutex<mpsc::Receiver<()>>>,
    }

    impl Hanging {
        fn new() -> Self {
            let (release, released) = mpsc::channel();
            Self {
                shared: SharedCheck::default(),
                started: Arc::default(),
                release,
                released: Arc::new(Mutex::new(released)),
            }
        }

        async fn call(&self) -> tokio::task::JoinHandle<Result<SetupStatus, String>> {
            let shared = self.shared.clone();
            let (started, released) = (self.started.clone(), self.released.clone());
            let call = tokio::spawn(async move {
                shared
                    .status(move || {
                        let number = started.fetch_add(1, Ordering::SeqCst) + 1;
                        released.lock().recv().unwrap();
                        answer(number)
                    })
                    .await
            });
            tokio::time::sleep(Duration::from_millis(20)).await;
            call
        }

        fn started(&self) -> u32 {
            self.started.load(Ordering::SeqCst)
        }
    }

    fn number(status: Result<SetupStatus, String>) -> String {
        status.unwrap().driver.version.unwrap()
    }

    #[tokio::test]
    async fn calls_share_a_check_that_hangs() {
        let hanging = Hanging::new();
        let mut calls = Vec::new();
        for _ in 0..5 {
            calls.push(hanging.call().await);
        }
        assert_eq!(hanging.started(), 1);

        hanging.release.send(()).unwrap();
        for call in calls {
            assert_eq!(number(call.await.unwrap()), "1");
        }
        // The next call checks again.
        hanging.release.send(()).unwrap();
        assert_eq!(number(hanging.call().await.await.unwrap()), "2");
    }

    #[tokio::test]
    async fn a_call_after_an_install_never_gets_an_older_answer() {
        let hanging = Hanging::new();
        let before = hanging.call().await;
        hanging.shared.computer_changed();
        let after = hanging.call().await;
        // Still never two at once
        assert_eq!(hanging.started(), 1);

        hanging.release.send(()).unwrap();
        assert_eq!(number(before.await.unwrap()), "1");
        hanging.release.send(()).unwrap();
        assert_eq!(number(after.await.unwrap()), "2");
    }

    #[tokio::test]
    async fn a_check_that_panics_does_not_block_the_next_one() {
        let shared = SharedCheck::default();
        assert!(shared.status(|| panic!("in the check")).await.is_err());
        assert_eq!(number(shared.status(|| answer(7)).await), "7");
    }
}
