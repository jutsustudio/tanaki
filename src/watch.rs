//! Rescans the library when files under it change.

use crate::scan::Scanner;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Watches `root` and triggers a scan once changes have been quiet for `quiet`, or
/// `max_wait` after the first change if they never stop (a long copy), so new files
/// show up while a big download is still running. Watching ends when the returned
/// watcher is dropped.
pub fn watch(
    root: &Path,
    scanner: Arc<Scanner>,
    quiet: Duration,
    max_wait: Duration,
) -> notify::Result<RecommendedWatcher> {
    // One pending signal is all settle() needs, so a burst cannot outrun the reader.
    let (tx, rx) = mpsc::sync_channel(1);
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res
            && !matches!(ev.kind, EventKind::Access(_))
        {
            let _ = tx.try_send(());
        }
    })?;
    watcher.watch(root, RecursiveMode::Recursive)?;
    std::thread::spawn(move || {
        while rx.recv().is_ok() {
            let open = settle(&rx, quiet, max_wait);
            scanner.trigger();
            if !open {
                break;
            }
        }
    });
    Ok(watcher)
}

/// Waits after a first event until `quiet` passes without one or `max_wait` passes in
/// total. Returns false when the channel closed.
fn settle(rx: &Receiver<()>, quiet: Duration, max_wait: Duration) -> bool {
    let start = Instant::now();
    loop {
        let left = max_wait.saturating_sub(start.elapsed());
        if left.is_zero() {
            return true;
        }
        match rx.recv_timeout(quiet.min(left)) {
            Ok(()) => {}
            Err(RecvTimeoutError::Timeout) => return true,
            Err(RecvTimeoutError::Disconnected) => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settle_returns_after_quiet_period() {
        let (tx, rx) = mpsc::channel();
        tx.send(()).unwrap();
        let t = Instant::now();
        assert!(settle(&rx, Duration::from_millis(100), Duration::from_secs(5)));
        let took = t.elapsed();
        assert!(took >= Duration::from_millis(100) && took < Duration::from_secs(2), "{took:?}");
        drop(tx);
    }

    #[test]
    fn settle_caps_wait_under_constant_changes() {
        let (tx, rx) = mpsc::channel();
        let feeder = std::thread::spawn(move || {
            for _ in 0..100 {
                if tx.send(()).is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let t = Instant::now();
        assert!(settle(&rx, Duration::from_millis(200), Duration::from_millis(500)));
        let took = t.elapsed();
        assert!(took >= Duration::from_millis(500) && took < Duration::from_millis(1500), "{took:?}");
        drop(rx);
        feeder.join().unwrap();
    }

    #[test]
    fn settle_reports_closed_channel() {
        let (tx, rx) = mpsc::channel::<()>();
        drop(tx);
        assert!(!settle(&rx, Duration::from_secs(1), Duration::from_secs(1)));
    }
}
