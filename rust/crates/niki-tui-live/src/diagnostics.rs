//! What the screen knows about its own speed, for `/debug`.
//!
//! A slow terminal is hard to diagnose by feel: the renderer, the event queue
//! and the model all look alike from the outside. These are counters the loop
//! actually produces — draw time per frame and the events one drain folded —
//! kept in a rolling window so a single stall does not dominate the average.

use std::time::{Duration, Instant};

/// Frames the rolling average covers.
///
/// Large enough that a tail percentile means something: P13 measures the p95
/// draw at 1k/10k/100k replayed rows, and a 32-frame window would report the
/// median of the tail instead of the tail.
pub(crate) const WINDOW: usize = 256;

/// Draw time over the newest frames, and the last drain's event count.
pub(crate) struct FrameStats {
    window: [Duration; WINDOW],
    next: usize,
    drawn: usize,
    events: usize,
}

impl FrameStats {
    pub(crate) const fn new() -> Self {
        Self {
            window: [Duration::ZERO; WINDOW],
            next: 0,
            drawn: 0,
            events: 0,
        }
    }

    /// Record one painted frame and the events folded into it.
    pub(crate) fn record(&mut self, draw: Duration, events: usize) {
        self.window[self.next] = draw;
        self.next = (self.next + 1) % WINDOW;
        self.drawn = (self.drawn + 1).min(WINDOW);
        self.events = events;
    }

    /// The newest frame's draw time.
    pub(crate) fn last(&self) -> Duration {
        self.window[(self.next + WINDOW - 1) % WINDOW]
    }

    /// The mean draw time over the frames recorded so far.
    pub(crate) fn average(&self) -> Duration {
        if self.drawn == 0 {
            return Duration::ZERO;
        }
        let total: Duration = self.window[..self.drawn].iter().sum();
        total / u32::try_from(self.drawn).unwrap_or(1)
    }

    /// How many frames the average covers.
    pub(crate) fn frames(&self) -> usize {
        self.drawn
    }

    /// Events the last drain folded into the screen.
    pub(crate) fn events(&self) -> usize {
        self.events
    }

    /// The draw time at percentile `p` (0.0..=1.0) of the recorded frames.
    ///
    /// Nearest-rank: the value at or above which `p` of the samples fall. The
    /// window includes a zero for every frame not drawn yet, so a young window
    /// reports the tail of what actually happened rather than a fabricated
    /// speed-up.
    pub(crate) fn percentile(&self, p: f64) -> Duration {
        if self.drawn == 0 {
            return Duration::ZERO;
        }
        let mut values = self.window[..self.drawn].to_vec();
        values.sort_unstable();
        let rank = (p * self.drawn as f64).ceil() as usize;
        let index = rank.saturating_sub(1).min(self.drawn - 1);
        values[index]
    }
}

/// Where one turn's wall time went, from events the screen already folds.
///
/// Every field is a duration the loop or the worker measured; nothing is
/// estimated and no content is recorded. The names match the five places a
/// person can feel a wait: the prompt sitting in the queue, the provider
/// before its first token, the tools between model turns, the session store
/// committing the turn, and the paint that showed the result.
#[derive(Debug, Default, Clone)]
pub(crate) struct TurnTiming {
    /// When the turn started being timed; `None` between turns.
    started: Option<Instant>,
    /// From the submit to the worker until the turn ended.
    pub(crate) total: Option<Duration>,
    /// From the worker received the prompt until the first model output.
    pub(crate) provider: Option<Duration>,
    /// Sum of the process outcomes the turn's shell calls reported.
    pub(crate) tools: Duration,
    /// From the turn ended until the session store committed its rows.
    pub(crate) storage: Option<Duration>,
    /// How many tool calls the timing covers.
    pub(crate) tool_calls: usize,
}

impl TurnTiming {
    /// Start collecting for a turn the worker just took.
    pub(crate) fn start() -> Self {
        Self {
            started: Some(Instant::now()),
            ..Self::default()
        }
    }

    /// Record the first model output of the turn, whenever it arrives.
    pub(crate) fn provider_first(&mut self) {
        if self.provider.is_none() {
            self.provider = self.started.map(|started| started.elapsed());
        }
    }

    /// Add one shell call's measured process duration.
    pub(crate) fn tool(&mut self, duration: Duration) {
        self.tools += duration;
        self.tool_calls += 1;
    }

    /// Record the storage commit and close the turn.
    pub(crate) fn finish(&mut self, storage: Duration) {
        self.storage = Some(storage);
        self.total = self.started.map(|started| started.elapsed());
        self.started = None;
    }
}

/// The process's peak resident memory, read from the kernel once.
///
/// Linux reports it in `VmHWM`; elsewhere there is no portable answer, so the
/// diagnostic says so rather than inventing a number.
pub(crate) fn peak_rss_kib() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmHWM:"))?;
    let field = line.split_whitespace().nth(1)?;
    field.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn the_average_covers_only_frames_actually_drawn() {
        let mut stats = FrameStats::new();
        assert_eq!(stats.average(), Duration::ZERO);
        stats.record(ms(2), 1);
        stats.record(ms(4), 0);
        assert_eq!(stats.frames(), 2);
        assert_eq!(stats.average(), ms(3));
        assert_eq!(stats.last(), ms(4));
        assert_eq!(stats.events(), 0);
    }

    #[test]
    fn the_window_forgets_its_oldest_frame() {
        let mut stats = FrameStats::new();
        for value in 0..WINDOW as u64 {
            stats.record(ms(value), 0);
        }
        assert_eq!(stats.frames(), WINDOW);
        // Replace the oldest (0 ms) with 100 ms: the average moves by
        // 100 / WINDOW and the count stays at the window size.
        stats.record(ms(100), 0);
        assert_eq!(stats.frames(), WINDOW);
        let total = ms((1..WINDOW as u64).sum::<u64>() + 100);
        assert_eq!(stats.average(), total / WINDOW as u32);
        assert_eq!(stats.last(), ms(100));
    }

    #[test]
    fn the_percentile_reports_a_tail_the_average_hides() {
        let mut stats = FrameStats::new();
        for value in 1..=100 {
            stats.record(ms(value), 0);
        }
        assert_eq!(stats.percentile(0.5), ms(50));
        assert_eq!(stats.percentile(0.95), ms(95));
        assert_eq!(stats.percentile(1.0), ms(100));
        assert_eq!(FrameStats::new().percentile(0.95), ms(0));
    }

    #[test]
    fn the_turn_timing_splits_submit_provider_tools_and_storage() {
        let mut timing = TurnTiming::start();
        assert!(timing.provider.is_none(), "nothing has answered yet");
        timing.provider_first();
        let provider = timing.provider.expect("first output recorded");
        assert!(provider.as_nanos() > 0, "measured, not estimated");
        // The first answer wins; a later one must not overwrite it.
        let first = timing.provider;
        std::thread::sleep(Duration::from_millis(2));
        timing.provider_first();
        assert_eq!(timing.provider, first);
        timing.tool(ms(120));
        timing.tool(ms(80));
        assert_eq!(timing.tools, ms(200));
        assert_eq!(timing.tool_calls, 2);
        timing.finish(ms(3));
        assert!(timing.started.is_none(), "the turn is closed");
        let total = timing.total.expect("closed");
        let storage = timing.storage.expect("closed");
        // Each clock is an independent real measurement: storage is handed in
        // from the caller and tool durations can overlap in a batch, so only
        // positivity is asserted, not an ordering between them.
        assert!(total.as_nanos() > 0);
        assert!(storage.as_nanos() > 0);
    }

    #[test]
    fn peak_rss_reads_the_kernel_or_admits_it_cannot() {
        // Either answer is honest; a fabricated number is not.
        if std::path::Path::new("/proc/self/status").exists() {
            assert!(peak_rss_kib().is_some_and(|value| value > 0));
        } else {
            assert_eq!(peak_rss_kib(), None);
        }
    }
}
