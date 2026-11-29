//! Every present's time since the one before, into a CSV file
//! (`VICTORY_FRAME_TIMES_FILE=<path>`; nothing is done when it is not set),
//! and every five seconds a line in the log with the mean, the median, p99
//! and the 1% low (the mean of the slowest 1% of frames), for those five
//! seconds and for the run so far.
//!
//! After crossducking/RAZDA4A-XEN dev d16ca9a (host.rs, `FramePacing`). The
//! file is `elapsed_s,dt_ms,draws`, one row a present, written through a
//! buffer on the presenting thread and flushed every five seconds; the
//! summaries are made on the logging thread (`slow::later`).

use std::io::Write;
use std::time::{Duration, Instant};

/// The mean, median, p99, 1% low and slowest of some frame times (ms).
#[derive(Debug, PartialEq)]
pub(super) struct Summary {
    pub count: usize,
    pub mean: f64,
    pub p50: f64,
    pub p99: f64,
    pub low1: f64,
    pub max: f64,
}

impl Summary {
    /// `None` without a frame.
    pub(super) fn of(frames: &[f32]) -> Option<Summary> {
        if frames.is_empty() {
            return None;
        }
        let mut sorted: Vec<f64> = frames.iter().map(|&f| f64::from(f)).collect();
        sorted.sort_unstable_by(f64::total_cmp);
        let n = sorted.len();
        // The smallest time that at least `p` of the frames are not slower than.
        let at = |p: f64| sorted[((p * n as f64).ceil() as usize).saturating_sub(1).min(n - 1)];
        let slowest = n.div_ceil(100);
        Some(Summary {
            count: n,
            mean: sorted.iter().sum::<f64>() / n as f64,
            p50: at(0.50),
            p99: at(0.99),
            low1: sorted[n - slowest..].iter().sum::<f64>() / slowest as f64,
            max: sorted[n - 1],
        })
    }

    fn text(&self) -> String {
        let fps = |ms: f64| if ms > 0.0 { 1000.0 / ms } else { 0.0 };
        format!(
            "{} frames, mean {:.2} ms ({:.1} fps), p50 {:.2} ms, p99 {:.2} ms, 1% low {:.2} ms ({:.1} fps), slowest {:.2} ms",
            self.count,
            self.mean,
            fps(self.mean),
            self.p50,
            self.p99,
            self.low1,
            fps(self.low1),
            self.max
        )
    }
}

pub(super) struct FrameTimes {
    file: std::io::BufWriter<std::fs::File>,
    started: Instant,
    last: Option<Instant>,
    drawn: u64,
    /// Since the last summary, and since the start.
    window: Vec<f32>,
    run: Vec<f32>,
    summed: Instant,
}

impl FrameTimes {
    /// `None` unless `VICTORY_FRAME_TIMES_FILE` names a file that could be
    /// made.
    pub(super) fn new() -> Option<FrameTimes> {
        let path = std::env::var_os("VICTORY_FRAME_TIMES_FILE").filter(|p| !p.is_empty())?;
        let file = match std::fs::File::create(&path) {
            Ok(file) => file,
            Err(error) => {
                tracing::warn!(?path, %error, "VICTORY_FRAME_TIMES_FILE: the file could not be made");
                return None;
            }
        };
        let mut file = std::io::BufWriter::with_capacity(64 << 10, file);
        let _ = writeln!(file, "elapsed_s,dt_ms,draws");
        tracing::info!(?path, "frame times go to a file (VICTORY_FRAME_TIMES_FILE)");
        let now = Instant::now();
        Some(FrameTimes {
            file,
            started: now,
            last: None,
            drawn: crate::draw::drawn(),
            window: Vec::with_capacity(1024),
            run: Vec::with_capacity(1 << 16),
            summed: now,
        })
    }

    /// A present just ended.
    pub(super) fn presented(&mut self) {
        let now = Instant::now();
        let drawn = crate::draw::drawn();
        let draws = drawn.saturating_sub(self.drawn);
        self.drawn = drawn;
        if let Some(last) = self.last.replace(now) {
            let ms = (now - last).as_secs_f64() * 1000.0;
            self.window.push(ms as f32);
            let _ = writeln!(self.file, "{:.3},{ms:.3},{draws}", (now - self.started).as_secs_f64());
        }
        if now - self.summed < Duration::from_secs(5) || self.window.is_empty() {
            return;
        }
        self.summed = now;
        let _ = self.file.flush();
        let window = std::mem::replace(&mut self.window, Vec::with_capacity(1024));
        self.run.extend_from_slice(&window);
        // The run's times go along as a copy (a few hundred KiB after an
        // hour): the logging thread sorts its own.
        let run = self.run.clone();
        super::slow::later(move || {
            if let (Some(w), Some(r)) = (Summary::of(&window), Summary::of(&run)) {
                tracing::info!("frame times, last 5 s: {}; the run so far: {}", w.text(), r.text());
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::Summary;

    #[test]
    fn the_summary_is_the_median_p99_and_the_slowest_hundredth() {
        assert_eq!(Summary::of(&[]), None);
        // 1..=200 ms: the median 100, p99 198, the slowest two 199 and 200.
        let frames: Vec<f32> = (1..=200).rev().map(|v| v as f32).collect();
        let s = Summary::of(&frames).unwrap();
        assert_eq!((s.count, s.p50, s.p99, s.low1, s.max), (200, 100.0, 198.0, 199.5, 200.0));
        assert!((s.mean - 100.5).abs() < 1e-9);
        // One frame: everything is that frame.
        let s = Summary::of(&[16.5]).unwrap();
        assert_eq!((s.p50, s.p99, s.low1, s.max), (16.5, 16.5, 16.5, 16.5));
    }
}
