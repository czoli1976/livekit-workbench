//! Time that the encoder needs for each frame, and a summary of what was reported.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Frames inside one encoder. In low-delay mode they come out in the order they went in.
#[derive(Default)]
pub struct FramesInEncoder(VecDeque<Instant>);

impl FramesInEncoder {
    pub fn sent(&mut self, at: Instant) {
        self.0.push_back(at);
    }

    /// The encoder refused the frame that was sent last.
    pub fn refused(&mut self) {
        self.0.pop_back();
    }

    /// Time from sending the oldest frame to its packet, or `None` for a packet without a frame.
    pub fn received(&mut self, at: Instant) -> Option<Duration> {
        self.0.pop_front().map(|sent| at.duration_since(sent))
    }
}

/// Reports since the last summary.
#[derive(Debug, Default, PartialEq)]
pub struct Reports {
    pub sent: u32,
    pub failed: u32,
    pub late: u32,
    pub total: Duration,
    pub longest: Duration,
}

impl Reports {
    pub fn add(&mut self, time: Duration, target: Duration, accepted: bool) {
        if accepted {
            self.sent += 1;
        } else {
            self.failed += 1;
        }
        self.late += u32::from(time > target);
        self.total += time;
        self.longest = self.longest.max(time);
    }

    pub fn summary(&self, target: Duration) -> Option<String> {
        let frames = self.sent + self.failed;
        if frames == 0 {
            return None;
        }
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        Some(format!(
            "{} frame times sent, {} failed; average {:.1} ms, longest {:.1} ms, {} over the {:.1} ms target",
            self.sent,
            self.failed,
            ms(self.total) / f64::from(frames),
            ms(self.longest),
            self.late,
            ms(target),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn overlapping_frames_keep_their_own_time() {
        let start = Instant::now();
        let mut frames = FramesInEncoder::default();
        frames.sent(start);
        frames.sent(start + 33 * MS);
        assert_eq!(frames.received(start + 40 * MS), Some(40 * MS));
        assert_eq!(frames.received(start + 60 * MS), Some(27 * MS));
        assert_eq!(frames.received(start + 61 * MS), None);
    }

    #[test]
    fn a_refused_frame_does_not_shift_the_others() {
        let start = Instant::now();
        let mut frames = FramesInEncoder::default();
        frames.sent(start);
        frames.sent(start + 33 * MS);
        frames.refused();
        frames.sent(start + 66 * MS);
        assert_eq!(frames.received(start + 40 * MS), Some(40 * MS));
        assert_eq!(frames.received(start + 90 * MS), Some(24 * MS));
    }

    #[test]
    fn the_summary_counts_failed_and_late_reports() {
        let mut reports = Reports::default();
        assert_eq!(reports.summary(33 * MS), None);
        reports.add(20 * MS, 33 * MS, true);
        reports.add(40 * MS, 33 * MS, false);
        assert_eq!(
            reports.summary(33 * MS).unwrap(),
            "1 frame times sent, 1 failed; average 30.0 ms, longest 40.0 ms, 1 over the 33.0 ms target"
        );
    }
}
