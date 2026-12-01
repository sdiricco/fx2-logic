//! Digital signal analysis.
//!
//! A capture does not keep raw samples: for each channel it stores the initial
//! level and the list of edges (sample indices where the level changes). For
//! signals such as a 20 kHz PWM this is orders of magnitude more compact, and
//! every query (level at a point, edges in a range, high time in a range) becomes
//! a binary search. That is what keeps rendering fast at any zoom level.

pub const CHANNELS: usize = 8;

/// Samples per block of the block index (see `Channel::build_blocks`).
pub const BLOCK: u64 = 1024;

/// A digital channel stored as initial level + edges.
#[derive(Clone, Debug, Default)]
pub struct Channel {
    /// Level of sample 0.
    pub initial: bool,
    /// Sorted sample indices where the level changes: from sample `edges[i]`
    /// onwards the level is the new one.
    pub edges: Vec<u64>,
    /// `cum_high[k]` = high samples before `edges[k]`. With these prefix sums the
    /// high time of any range costs two binary searches instead of an edge walk.
    cum_high: Vec<u64>,
    /// Block index: for each boundary `i * BLOCK`, (edges before, high samples before).
    /// It is small (16 bytes per 1024 samples) and cache friendly: when zoomed far
    /// out, rendering reads only this and never touches the edge list.
    blocks: Vec<(u64, u64)>,
}

impl Channel {
    pub fn new(initial: bool, edges: Vec<u64>) -> Self {
        let mut cum_high = Vec::with_capacity(edges.len());
        let (mut level, mut pos, mut acc) = (initial, 0u64, 0u64);
        for &e in &edges {
            if level {
                acc += e - pos;
            }
            cum_high.push(acc);
            pos = e;
            level = !level;
        }
        Channel {
            initial,
            edges,
            cum_high,
            blocks: Vec::new(),
        }
    }

    /// Appends an edge after all existing ones (live capture).
    pub fn push_edge(&mut self, e: u64) {
        let k = self.edges.len();
        let h = self.high_before_k(e, k);
        self.cum_high.push(h);
        self.edges.push(e);
    }

    /// Extends the block index with the full blocks now covered by `len` samples
    /// (live capture). All edges before `len` must already have been pushed.
    pub fn extend_blocks(&mut self, len: u64) {
        let mut k = self.blocks.last().map_or(0, |b| b.0 as usize);
        while (self.blocks.len() as u64) * BLOCK <= len {
            let s = self.blocks.len() as u64 * BLOCK;
            k = self.lower_bound_from(k, s);
            self.blocks.push((k as u64, self.high_before_k(s, k)));
        }
    }

    /// Builds the block index for a capture of `len` samples.
    pub fn build_blocks(&mut self, len: u64) {
        let n = len.div_ceil(BLOCK) as usize;
        let mut blocks = Vec::with_capacity(n + 1);
        let mut k = 0;
        for i in 0..=n as u64 {
            let s = (i * BLOCK).min(len);
            k = self.lower_bound_from(k, s);
            blocks.push((k as u64, self.high_before_k(s, k)));
        }
        self.blocks = blocks;
    }

    /// Like `scan_columns`, with bounds expressed in blocks (`BLOCK` samples): index
    /// lookups only, no searching. An edge exactly on a boundary marks the column
    /// as busy; at this zoom level that is less than a pixel.
    pub fn scan_blocks(&self, bounds: &[usize]) -> Vec<Column> {
        bounds
            .windows(2)
            .map(|w| {
                let last = self.blocks.len() - 1;
                let (a, b) = (w[0].min(last), w[1].min(last).max(w[0].min(last)));
                let (ka, ha) = self.blocks[a];
                let (kb, hb) = self.blocks[b];
                Column {
                    edges: (kb - ka) as usize,
                    level: self.initial ^ (ka % 2 == 1),
                    high: hb - ha,
                }
            })
            .collect()
    }

    pub fn has_blocks(&self) -> bool {
        !self.blocks.is_empty()
    }

    /// High samples in `[0, s)`.
    #[inline]
    fn high_before(&self, s: u64) -> u64 {
        self.high_before_k(s, self.edges.partition_point(|&e| e < s))
    }

    /// Like `high_before`, with `k` = number of edges < `s` already known.
    #[inline]
    fn high_before_k(&self, s: u64, k: usize) -> u64 {
        if k == 0 {
            return if self.initial { s } else { 0 };
        }
        let e = self.edges[k - 1];
        // Level after edge k-1.
        let level = self.initial ^ (k - 1).is_multiple_of(2);
        self.cum_high[k - 1] + if level { s - e } else { 0 }
    }

    /// Number of edges with index <= `s`.
    #[inline]
    pub fn edges_upto(&self, s: u64) -> usize {
        self.edges.partition_point(|&e| e <= s)
    }

    /// Level at sample `s`.
    #[inline]
    pub fn level_at(&self, s: u64) -> bool {
        self.initial ^ (self.edges_upto(s) % 2 == 1)
    }

    /// Edges with index in `[a, b)`.
    #[inline]
    pub fn edges_in(&self, a: u64, b: u64) -> &[u64] {
        let i = self.edges.partition_point(|&e| e < a);
        let j = self.edges.partition_point(|&e| e < b);
        &self.edges[i..j.max(i)]
    }

    /// High samples in `[a, b)`.
    pub fn high_samples(&self, a: u64, b: u64) -> u64 {
        if b <= a {
            return 0;
        }
        self.high_before(b) - self.high_before(a)
    }

    /// Number of edges < `s`, searching forward from `from` with exponential search.
    /// For increasing queries this costs O(log(edges skipped)), not O(log(all)).
    #[inline]
    pub fn lower_bound_from(&self, from: usize, s: u64) -> usize {
        let e = &self.edges;
        let n = e.len();
        if from >= n || e[from] >= s {
            return from;
        }
        let (mut lo, mut step) = (from, 1usize); // invariant: e[lo] < s
        let mut hi = from + 1;
        while hi < n && e[hi] < s {
            lo = hi;
            step *= 2;
            hi = from + step;
        }
        let hi = hi.min(n);
        lo + 1 + e[lo + 1..hi].partition_point(|&x| x < s)
    }

    /// Per-pixel-column analysis: `bounds` are increasing sample boundaries, one
    /// column per consecutive pair. For each column: inner edges, level at the
    /// start and high samples.
    pub fn scan_columns(&self, bounds: &[u64]) -> Vec<Column> {
        let mut out = Vec::with_capacity(bounds.len().saturating_sub(1));
        let mut k = 0usize;
        for w in bounds.windows(2) {
            let (a, b) = (w[0], w[1].max(w[0]));
            let ka = self.lower_bound_from(k, a + 1); // edges <= a
            let kb = self.lower_bound_from(ka, b); // edges < b
            let level = self.initial ^ (ka % 2 == 1);
            let high = if b > a {
                let ka0 = self.lower_bound_from(k, a); // edges < a
                self.high_before_k(b, kb) - self.high_before_k(a, ka0)
            } else {
                0
            };
            out.push(Column {
                edges: kb - ka,
                level,
                high,
            });
            k = ka;
        }
        out
    }
}

/// Extracts edges from a stream of raw 1-byte samples (bit n = channel n),
/// chunk after chunk.
#[derive(Default)]
pub struct EdgeExtractor {
    prev: Option<u8>,
    pos: u64,
}

impl EdgeExtractor {
    /// Feeds a chunk, appending edge indices to `out[ch]`. Returns the very first
    /// sample of the stream (only on the call that sees it).
    pub fn feed(&mut self, data: &[u8], out: &mut [Vec<u64>]) -> Option<u8> {
        let (mut prev, skip, first) = match self.prev {
            Some(p) => (p, 0, None),
            None => match data.first() {
                Some(&b) => (b, 1, Some(b)),
                None => return None,
            },
        };
        for (i, &b) in data.iter().enumerate().skip(skip) {
            let mut diff = b ^ prev;
            while diff != 0 {
                let ch = diff.trailing_zeros() as usize;
                out[ch].push(self.pos + i as u64);
                diff &= diff - 1;
            }
            prev = b;
        }
        self.prev = Some(prev);
        self.pos += data.len() as u64;
        first
    }

    /// Samples consumed so far.
    pub fn len(&self) -> u64 {
        self.pos
    }
}

/// Result of `Channel::scan_columns` for one column.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Column {
    pub edges: usize,
    pub level: bool,
    pub high: u64,
}

/// A complete capture.
#[derive(Clone, Debug, Default)]
pub struct Capture {
    /// Sample rate (Hz).
    pub rate: f64,
    /// Number of samples.
    pub len: u64,
    pub channels: Vec<Channel>,
}

impl Capture {
    /// Builds the channels from raw 1-byte samples (bit n = channel n).
    /// A single pass over the data: each byte is compared with the previous one.
    pub fn from_samples(rate: f64, data: &[u8]) -> Self {
        let mut edges: Vec<Vec<u64>> = vec![Vec::new(); CHANNELS];
        let first = EdgeExtractor::default().feed(data, &mut edges).unwrap_or(0);
        let channels = edges
            .into_iter()
            .enumerate()
            .map(|(ch, e)| Channel::new(first & (1 << ch) != 0, e))
            .collect();
        Capture::new(rate, data.len() as u64, channels)
    }

    /// An empty capture that grows with `append` (live capture).
    pub fn live(rate: f64, first: u8) -> Self {
        let channels = (0..CHANNELS)
            .map(|ch| Channel::new(first & (1 << ch) != 0, Vec::new()))
            .collect();
        Capture {
            rate,
            len: 0,
            channels,
        }
    }

    /// Appends new edges (from an `EdgeExtractor`) and grows the capture to `len` samples.
    pub fn append(&mut self, len: u64, edges: Vec<Vec<u64>>) {
        for (ch, new) in self.channels.iter_mut().zip(edges) {
            for e in new {
                ch.push_edge(e);
            }
            ch.extend_blocks(len);
        }
        self.len = len;
    }

    /// Rebuilds the block index including the last partial block (end of a live capture).
    pub fn finish(&mut self) {
        let len = self.len;
        for ch in &mut self.channels {
            ch.build_blocks(len);
        }
    }

    /// Total number of stored edges (memory use is ~16 bytes per edge).
    pub fn edge_count(&self) -> usize {
        self.channels.iter().map(|c| c.edges.len()).sum()
    }

    /// Creates the capture and builds the block index of every channel.
    pub fn new(rate: f64, len: u64, mut channels: Vec<Channel>) -> Self {
        channels.resize(CHANNELS, Channel::default());
        for ch in &mut channels {
            ch.build_blocks(len);
        }
        Capture {
            rate,
            len,
            channels,
        }
    }

    pub fn duration_s(&self) -> f64 {
        self.len as f64 / self.rate
    }
}

/// Measurements of a channel over a range.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    /// Number of edges in the range.
    pub edges: usize,
    /// `Some(level)` if the signal never changes in the range.
    pub constant: Option<bool>,
    /// Average frequency (Hz), from rising edges.
    pub freq: Option<f64>,
    /// Duty cycle 0..1, over whole periods (or over the range if < 2 periods).
    pub duty: f64,
    /// Minimum / maximum period (s), to spot jitter.
    pub period_min: Option<f64>,
    pub period_max: Option<f64>,
    /// Average high pulse width (s).
    pub high_width: Option<f64>,
}

pub fn stats(ch: &Channel, rate: f64, a: u64, b: u64) -> Stats {
    let mut st = Stats::default();
    if b <= a {
        return st;
    }
    st.edges = ch.edges_in(a + 1, b).len();
    if st.edges == 0 {
        let lvl = ch.level_at(a);
        st.constant = Some(lvl);
        st.duty = if lvl { 1.0 } else { 0.0 };
        return st;
    }

    // Edge indices of the range: index arithmetic and binary searches only, no
    // edge walk (fast even with millions of edges).
    let i = ch.edges.partition_point(|&e| e < a + 1);
    let j = ch.edges.partition_point(|&e| e < b);
    // Edge k is rising if initial ^ (k is even).
    let is_rise = |k: usize| ch.initial ^ k.is_multiple_of(2);
    let k0 = if is_rise(i) { i } else { i + 1 };
    let k1 = if j > 0 && is_rise(j - 1) {
        j - 1
    } else {
        j.saturating_sub(2)
    };
    if k0 < j && k1 < j && k1 > k0 {
        let n = ((k1 - k0) / 2) as f64; // whole periods
        let (first, last) = (ch.edges[k0], ch.edges[k1]);
        let high = ch.high_samples(first, last);
        st.freq = Some(n * rate / (last - first) as f64);
        st.duty = high as f64 / (last - first) as f64;
        st.high_width = Some(high as f64 / n / rate);
        // Jitter: only when there are not too many periods to walk.
        if k1 - k0 <= 400_000 {
            let (mut pmin, mut pmax) = (u64::MAX, 0);
            let mut k = k0;
            while k + 2 <= k1 {
                let p = ch.edges[k + 2] - ch.edges[k];
                pmin = pmin.min(p);
                pmax = pmax.max(p);
                k += 2;
            }
            st.period_min = Some(pmin as f64 / rate);
            st.period_max = Some(pmax as f64 / rate);
        }
    } else {
        st.duty = ch.high_samples(a, b) as f64 / (b - a) as f64;
    }
    st
}

/// Duty cycle over time: one point (time in s, duty in %) per window.
/// Each window costs two binary searches, so long captures stay fast.
pub fn duty_series(ch: &Channel, rate: f64, len: u64, window_s: f64) -> Vec<[f64; 2]> {
    let w = ((window_s * rate) as u64).max(1);
    let mut out = Vec::with_capacity((len / w + 1) as usize);
    let mut a = 0;
    while a < len {
        let b = (a + w).min(len);
        let duty = ch.high_samples(a, b) as f64 / (b - a) as f64;
        out.push([(a + b) as f64 / 2.0 / rate, duty * 100.0]);
        a = b;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PWM on one channel: period `p` samples, `h` high samples, `n` periods.
    fn pwm_samples(p: usize, h: usize, n: usize, bit: u8) -> Vec<u8> {
        (0..p * n)
            .map(|i| if i % p < h { 1 << bit } else { 0 })
            .collect()
    }

    #[test]
    fn edges_from_samples() {
        let data = [0b00, 0b01, 0b01, 0b11, 0b10, 0b00];
        let c = Capture::from_samples(1.0, &data);
        assert_eq!(c.len, 6);
        assert!(!c.channels[0].initial);
        assert_eq!(c.channels[0].edges, vec![1, 4]);
        assert_eq!(c.channels[1].edges, vec![3, 5]);
        assert!(c.channels[2].edges.is_empty());
    }

    #[test]
    fn level_queries() {
        let c = Capture::from_samples(1.0, &[0, 1, 1, 0, 0, 1]);
        let ch = &c.channels[0];
        let levels: Vec<bool> = (0..6).map(|s| ch.level_at(s)).collect();
        assert_eq!(levels, vec![false, true, true, false, false, true]);
        assert_eq!(ch.high_samples(0, 6), 3);
        assert_eq!(ch.high_samples(2, 5), 1);
        // Columns [0,2) [2,4) [4,6): inner edges, initial level, high samples.
        let cols = ch.scan_columns(&[0, 2, 4, 6]);
        assert_eq!(
            cols[0],
            Column {
                edges: 1,
                level: false,
                high: 1
            }
        );
        assert_eq!(
            cols[1],
            Column {
                edges: 1,
                level: true,
                high: 1
            }
        );
        assert_eq!(
            cols[2],
            Column {
                edges: 1,
                level: false,
                high: 1
            }
        );
    }

    #[test]
    fn high_samples_matches_brute_force() {
        let data: Vec<u8> = (0..500u32)
            .map(|i| ((i * 7919 % 13 < 5) as u8) | (((i / 37) % 2) as u8) << 1)
            .collect();
        let c = Capture::from_samples(1.0, &data);
        for (ch, chan) in c.channels.iter().enumerate().take(2) {
            for (a, b) in [(0, 500), (3, 17), (100, 101), (250, 499), (0, 1), (37, 74)] {
                let brute = data[a..b].iter().filter(|&&x| x & (1 << ch) != 0).count() as u64;
                assert_eq!(
                    chan.high_samples(a as u64, b as u64),
                    brute,
                    "ch{ch} {a}..{b}"
                );
            }
        }
    }

    #[test]
    fn scan_columns_matches_brute_force() {
        let data: Vec<u8> = (0..997u32)
            .map(|i| ((i * 7919 % 11 < 4) as u8) | (((i / 23) % 2) as u8) << 1)
            .collect();
        let c = Capture::from_samples(1.0, &data);
        for (ch, chan) in c.channels.iter().enumerate().take(2) {
            for step in [1u64, 3, 7, 50, 200] {
                let bounds: Vec<u64> = (0..=997 / step).map(|i| i * step).collect();
                for (w, col) in bounds.windows(2).zip(chan.scan_columns(&bounds)) {
                    let (a, b) = (w[0] as usize, w[1] as usize);
                    let bit = |i: usize| data[i] & (1 << ch) != 0;
                    let edges = (a + 1..b).filter(|&i| bit(i) != bit(i - 1)).count();
                    let high = (a..b).filter(|&i| bit(i)).count() as u64;
                    assert_eq!(
                        col,
                        Column {
                            edges,
                            level: bit(a),
                            high
                        },
                        "ch{ch} {a}..{b}"
                    );
                }
            }
        }
    }

    #[test]
    fn block_scan_matches_exact_scan() {
        let data: Vec<u8> = (0..50_000u32)
            .map(|i| ((i / 300) % 2 == 0 && i % 7 < 3) as u8)
            .collect();
        let c = Capture::from_samples(1.0, &data);
        let ch = &c.channels[0];
        let blk: Vec<usize> = (0..=48).step_by(3).collect();
        let smp: Vec<u64> = blk.iter().map(|&b| b as u64 * BLOCK).collect();
        for (x, y) in ch.scan_blocks(&blk).iter().zip(ch.scan_columns(&smp)) {
            assert_eq!(x.high, y.high);
            // The level only matters for columns without edges.
            if x.edges == 0 {
                assert_eq!(y.edges, 0);
                assert_eq!(x.level, y.level);
            }
        }
    }

    #[test]
    fn live_append_matches_batch() {
        // The same data fed in uneven chunks must give the same capture as a batch.
        let data: Vec<u8> = (0..20_000u32)
            .map(|i| ((i * 7919 % 13 < 5) as u8) | (((i / 300) % 2) as u8) << 3)
            .collect();
        let batch = Capture::from_samples(1e6, &data);
        let mut ex = EdgeExtractor::default();
        let mut live: Option<Capture> = None;
        for chunk in data.chunks(1777) {
            let mut edges = vec![Vec::new(); CHANNELS];
            if let Some(first) = ex.feed(chunk, &mut edges) {
                live = Some(Capture::live(1e6, first));
            }
            live.as_mut().unwrap().append(ex.len(), edges);
        }
        let mut live = live.unwrap();
        // Block index while growing (full blocks only) matches the batch one.
        for ch in [0, 3] {
            let blk: Vec<usize> = (0..=19).collect();
            assert_eq!(
                live.channels[ch].scan_blocks(&blk),
                batch.channels[ch].scan_blocks(&blk)
            );
        }
        live.finish();
        assert_eq!(live.len, batch.len);
        for (a, b) in live.channels.iter().zip(&batch.channels) {
            assert_eq!(a.initial, b.initial);
            assert_eq!(a.edges, b.edges);
            assert_eq!(a.high_samples(0, live.len), b.high_samples(0, batch.len));
        }
        assert_eq!(
            live.channels[0].scan_blocks(&[0, 19, 20]),
            batch.channels[0].scan_blocks(&[0, 19, 20])
        );
    }

    #[test]
    fn pwm_stats() {
        // 20 kHz at 4 MHz = 200-sample period, 57.5% duty = 115 samples.
        let data = pwm_samples(200, 115, 50, 0);
        let c = Capture::from_samples(4e6, &data);
        let st = stats(&c.channels[0], c.rate, 0, c.len);
        assert!((st.freq.unwrap() - 20_000.0).abs() < 1e-6);
        assert!((st.duty - 0.575).abs() < 1e-9);
        assert_eq!(st.period_min, st.period_max);
        assert!((st.high_width.unwrap() - 115.0 / 4e6).abs() < 1e-12);
        assert_eq!(st.constant, None);
    }

    #[test]
    fn constant_channel() {
        let c = Capture::from_samples(1e6, &[0b10; 100]);
        let st = stats(&c.channels[1], c.rate, 0, 100);
        assert_eq!(st.constant, Some(true));
        assert_eq!(st.duty, 1.0);
        let st0 = stats(&c.channels[0], c.rate, 0, 100);
        assert_eq!(st0.constant, Some(false));
    }

    #[test]
    fn duty_series_follows_ramp() {
        // Two sections: 25% duty, then 75%.
        let mut data = pwm_samples(100, 25, 100, 0);
        data.extend(pwm_samples(100, 75, 100, 0));
        let c = Capture::from_samples(1e6, &data);
        let s = duty_series(&c.channels[0], c.rate, c.len, 0.001);
        assert_eq!(s.len(), 20);
        assert!((s[0][1] - 25.0).abs() < 1e-9);
        assert!((s[19][1] - 75.0).abs() < 1e-9);
    }

    /// Performance: 10 million edges (1 MHz clock for 5 s at 24 MHz).
    /// Measurements and a 2400-column "frame" must stay well under a millisecond.
    #[test]
    fn big_capture_is_fast() {
        let rate = 24e6;
        let len = 120_000_000u64;
        let edges: Vec<u64> = (1..10_000_000u64).map(|k| k * 12).collect(); // period 24, 50% duty
        let ch = Channel::new(true, edges);
        let t = std::time::Instant::now();
        let st = stats(&ch, rate, 0, len);
        let t_stats = t.elapsed();
        assert!((st.freq.unwrap() - 1e6).abs() < 1.0);
        assert!((st.duty - 0.5).abs() < 1e-6);

        let mut ch = ch;
        ch.build_blocks(len);
        let t = std::time::Instant::now();
        let nb = (len / BLOCK) as usize;
        let bounds: Vec<usize> = (0..=2400).map(|px| px * nb / 2400).collect();
        let cols = ch.scan_blocks(&bounds);
        let t_frame = t.elapsed();
        assert_eq!(cols.len(), 2400);
        assert!(cols.iter().all(|c| c.edges > 0));
        // Every column has 50% duty.
        for (w, c) in bounds.windows(2).zip(&cols) {
            let col_len = ((w[1] - w[0]) as u64 * BLOCK) as f64;
            assert!((c.high as f64 / col_len - 0.5).abs() < 0.01);
        }
        eprintln!("stats: {t_stats:?}, frame: {t_frame:?}");
        // Timing limits are skipped on CI: shared runners are too noisy.
        if !cfg!(debug_assertions) && std::env::var_os("CI").is_none() {
            assert!(t_stats.as_millis() < 50, "slow stats: {t_stats:?}");
            assert!(t_frame.as_micros() < 500, "slow frame: {t_frame:?}");
        }
    }
}
