//! Work asked for more often than it is worth doing.

use std::time::Duration;

use tokio::sync::Notify;

/// Runs a piece of work when asked, leaving a gap after each run. The first
/// request runs at once; those made during a run or the gap after it share
/// the next one, so no request waits longer than a run and a gap.
#[derive(Default)]
pub(super) struct Spaced {
    asked: Notify,
}

impl Spaced {
    pub(super) fn ask(&self) {
        self.asked.notify_one();
    }

    /// Never returns. One caller at a time.
    pub(super) async fn run<F: Future<Output = ()>>(
        &self,
        gap: Duration,
        mut work: impl FnMut() -> F,
    ) {
        loop {
            self.asked.notified().await;
            work().await;
            tokio::time::sleep(gap).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{Instant, sleep};

    const GAP: Duration = Duration::from_secs(600);
    const WORK: Duration = Duration::from_secs(5);

    /// When each run began, for requests made at `asks` (seconds).
    async fn runs(asks: &[u64]) -> Vec<u64> {
        let spaced = Spaced::default();
        let start = Instant::now();
        let mut began = Vec::new();
        let run = spaced.run(GAP, || {
            began.push(start.elapsed().as_secs());
            sleep(WORK)
        });
        let ask = async {
            for at in asks {
                tokio::time::sleep_until(start + Duration::from_secs(*at)).await;
                spaced.ask();
            }
            sleep(GAP * 3).await;
        };
        tokio::select! {
            () = run => {}
            () = ask => {}
        }
        began
    }

    #[tokio::test(start_paused = true)]
    async fn a_lone_request_runs_at_once() {
        assert_eq!(runs(&[30]).await, [30]);
        assert_eq!(runs(&[30, 3000]).await, [30, 3000]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_busy_queue_shares_runs() {
        // Eighteen imports, two minutes apart.
        let asks: Vec<u64> = (0..18).map(|n| n * 120).collect();
        assert_eq!(runs(&asks).await, [0, 605, 1210, 1815, 2420]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_during_a_run_gets_another() {
        assert_eq!(runs(&[0, 2]).await, [0, 605]);
    }
}
