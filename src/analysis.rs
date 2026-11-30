//! Analisi dei segnali digitali.
//!
//! Una cattura non tiene i campioni grezzi ma solo, per ogni canale, il livello
//! iniziale e la lista dei fronti (indici dei campioni in cui il livello cambia).
//! Per segnali come un PWM a 20 kHz e' qualche migliaio di volte piu' compatto,
//! e tutte le query (livello in un punto, fronti in un intervallo) diventano
//! ricerche binarie: e' questo che rende veloce il disegno a qualsiasi zoom.

pub const CHANNELS: usize = 8;

/// Campioni per blocco dell'indice a blocchi (vedi `Channel::build_blocks`).
pub const BLOCK: u64 = 1024;

/// Un canale digitale come livello iniziale + fronti.
#[derive(Clone, Debug, Default)]
pub struct Channel {
    /// Livello del campione 0.
    pub initial: bool,
    /// Indici (ordinati) dei campioni in cui il livello cambia: dal campione
    /// `edges[i]` in poi il livello e' quello nuovo.
    pub edges: Vec<u64>,
    /// `cum_high[k]` = campioni alti prima di `edges[k]`. Con questa somma il tempo
    /// alto in qualsiasi intervallo costa due ricerche binarie, non un giro sui fronti.
    cum_high: Vec<u64>,
    /// Indice a blocchi: per ogni confine `i * BLOCK` (fronti prima, campioni alti prima).
    /// E' piccolo (16 byte ogni 1024 campioni) e sta in cache: a zoom largo il disegno
    /// legge solo questo, senza toccare la lista dei fronti.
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
        Channel { initial, edges, cum_high, blocks: Vec::new() }
    }

    /// Costruisce l'indice a blocchi per una cattura di `len` campioni.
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

    /// Come `scan_columns`, ma con confini espressi in blocchi (`BLOCK` campioni):
    /// solo letture dall'indice, nessuna ricerca. Un fronte esattamente sul confine
    /// rende "piena" la colonna: a questo zoom e' meno di un pixel.
    pub fn scan_blocks(&self, bounds: &[usize]) -> Vec<Column> {
        bounds
            .windows(2)
            .map(|w| {
                let last = self.blocks.len() - 1;
                let (a, b) = (w[0].min(last), w[1].min(last).max(w[0].min(last)));
                let (ka, ha) = self.blocks[a];
                let (kb, hb) = self.blocks[b];
                Column { edges: (kb - ka) as usize, level: self.initial ^ (ka % 2 == 1), high: hb - ha }
            })
            .collect()
    }

    pub fn has_blocks(&self) -> bool {
        !self.blocks.is_empty()
    }

    /// Campioni alti in `[0, s)`.
    #[inline]
    fn high_before(&self, s: u64) -> u64 {
        self.high_before_k(s, self.edges.partition_point(|&e| e < s))
    }

    /// Come `high_before`, con `k` = numero di fronti < `s` gia' noto.
    #[inline]
    fn high_before_k(&self, s: u64, k: usize) -> u64 {
        if k == 0 {
            return if self.initial { s } else { 0 };
        }
        let e = self.edges[k - 1];
        // Livello dopo il fronte k-1.
        let level = self.initial ^ ((k - 1) % 2 == 0);
        self.cum_high[k - 1] + if level { s - e } else { 0 }
    }

    /// Numero di fronti con indice <= `s`.
    #[inline]
    pub fn edges_upto(&self, s: u64) -> usize {
        self.edges.partition_point(|&e| e <= s)
    }

    /// Livello al campione `s`.
    #[inline]
    pub fn level_at(&self, s: u64) -> bool {
        self.initial ^ (self.edges_upto(s) % 2 == 1)
    }

    /// Fronti con indice in `[a, b)`.
    #[inline]
    pub fn edges_in(&self, a: u64, b: u64) -> &[u64] {
        let i = self.edges.partition_point(|&e| e < a);
        let j = self.edges.partition_point(|&e| e < b);
        &self.edges[i..j.max(i)]
    }

    /// Campioni a livello alto in `[a, b)`.
    pub fn high_samples(&self, a: u64, b: u64) -> u64 {
        if b <= a {
            return 0;
        }
        self.high_before(b) - self.high_before(a)
    }

    /// Numero di fronti < `s`, cercando da `from` in avanti con ricerca esponenziale.
    /// Per query in ordine crescente costa O(log(fronti saltati)), non O(log(tutti)).
    #[inline]
    pub fn lower_bound_from(&self, from: usize, s: u64) -> usize {
        let e = &self.edges;
        let n = e.len();
        if from >= n || e[from] >= s {
            return from;
        }
        let (mut lo, mut step) = (from, 1usize); // invariante: e[lo] < s
        let mut hi = from + 1;
        while hi < n && e[hi] < s {
            lo = hi;
            step *= 2;
            hi = from + step;
        }
        let hi = hi.min(n);
        lo + 1 + e[lo + 1..hi].partition_point(|&x| x < s)
    }

    /// Analisi per colonne di pixel: `bounds` sono i confini (crescenti) in campioni,
    /// una colonna per ogni coppia consecutiva. Per ogni colonna: fronti interni,
    /// livello all'inizio e campioni alti.
    pub fn scan_columns(&self, bounds: &[u64]) -> Vec<Column> {
        let mut out = Vec::with_capacity(bounds.len().saturating_sub(1));
        let mut k = 0usize;
        for w in bounds.windows(2) {
            let (a, b) = (w[0], w[1].max(w[0]));
            let ka = self.lower_bound_from(k, a + 1); // fronti <= a
            let kb = self.lower_bound_from(ka, b); // fronti < b
            let level = self.initial ^ (ka % 2 == 1);
            let high = if b > a {
                let ka0 = self.lower_bound_from(k, a); // fronti < a
                self.high_before_k(b, kb) - self.high_before_k(a, ka0)
            } else {
                0
            };
            out.push(Column { edges: kb - ka, level, high });
            k = ka;
        }
        out
    }
}

/// Risultato di `Channel::scan_columns` per una colonna.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Column {
    pub edges: usize,
    pub level: bool,
    pub high: u64,
}

/// Una cattura completa.
#[derive(Clone, Debug, Default)]
pub struct Capture {
    /// Frequenza di campionamento (Hz).
    pub rate: f64,
    /// Numero di campioni.
    pub len: u64,
    pub channels: Vec<Channel>,
}

impl Capture {
    /// Costruisce i canali da campioni grezzi a 1 byte (bit n = canale n).
    /// Un solo passaggio sui dati: confronta ogni byte col precedente.
    pub fn from_samples(rate: f64, data: &[u8]) -> Self {
        let initial: Vec<bool> = (0..CHANNELS).map(|ch| data.first().is_some_and(|b| b & (1 << ch) != 0)).collect();
        let mut edges: Vec<Vec<u64>> = vec![Vec::new(); CHANNELS];
        if let Some(&first) = data.first() {
            let mut prev = first;
            for (i, &b) in data.iter().enumerate().skip(1) {
                let mut diff = b ^ prev;
                while diff != 0 {
                    let ch = diff.trailing_zeros() as usize;
                    edges[ch].push(i as u64);
                    diff &= diff - 1;
                }
                prev = b;
            }
        }
        let channels = initial.into_iter().zip(edges).map(|(i, e)| Channel::new(i, e)).collect();
        Capture::new(rate, data.len() as u64, channels)
    }

    /// Crea la cattura e costruisce gli indici a blocchi di tutti i canali.
    pub fn new(rate: f64, len: u64, mut channels: Vec<Channel>) -> Self {
        channels.resize(CHANNELS, Channel::default());
        for ch in &mut channels {
            ch.build_blocks(len);
        }
        Capture { rate, len, channels }
    }

    pub fn duration_s(&self) -> f64 {
        self.len as f64 / self.rate
    }
}

/// Misure di un canale su un intervallo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    /// Numero di fronti nell'intervallo.
    pub edges: usize,
    /// `Some(livello)` se il segnale non cambia mai nell'intervallo.
    pub constant: Option<bool>,
    /// Frequenza media (Hz), dai fronti di salita.
    pub freq: Option<f64>,
    /// Duty cycle 0..1, sui periodi completi (o sull'intervallo se < 2 periodi).
    pub duty: f64,
    /// Periodo minimo / massimo (s), per vedere il jitter.
    pub period_min: Option<f64>,
    pub period_max: Option<f64>,
    /// Durata media dell'impulso alto (s).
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

    // Indici dei fronti nell'intervallo: tutto con aritmetica sugli indici e
    // ricerche binarie, senza scorrere i fronti (veloce anche con milioni di fronti).
    let i = ch.edges.partition_point(|&e| e < a + 1);
    let j = ch.edges.partition_point(|&e| e < b);
    // Il fronte k e' di salita se initial ^ (k pari).
    let is_rise = |k: usize| ch.initial ^ (k % 2 == 0);
    let k0 = if is_rise(i) { i } else { i + 1 };
    let k1 = if j > 0 && is_rise(j - 1) { j - 1 } else { j.saturating_sub(2) };
    if k0 < j && k1 < j && k1 > k0 {
        let n = ((k1 - k0) / 2) as f64; // periodi completi
        let (first, last) = (ch.edges[k0], ch.edges[k1]);
        let high = ch.high_samples(first, last);
        st.freq = Some(n * rate / (last - first) as f64);
        st.duty = high as f64 / (last - first) as f64;
        st.high_width = Some(high as f64 / n / rate);
        // Jitter: solo se i periodi non sono troppi da scorrere.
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

/// Duty cycle nel tempo: un punto (tempo in s, duty in %) per ogni finestra.
/// Costo proporzionale ai fronti, quindi veloce anche su catture lunghe.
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

/// Campioni in cui due canali sono alti insieme in `[a, b)`.
/// Serve per i ponti H: avanti e indietro non devono mai essere attivi insieme.
pub fn overlap_samples(x: &Channel, y: &Channel, a: u64, b: u64) -> u64 {
    if b <= a {
        return 0;
    }
    let ex = x.edges_in(a + 1, b);
    let ey = y.edges_in(a + 1, b);
    let (mut lx, mut ly) = (x.level_at(a), y.level_at(a));
    let (mut i, mut j) = (0, 0);
    let mut pos = a;
    let mut total = 0;
    loop {
        let nx = ex.get(i).copied().unwrap_or(b);
        let ny = ey.get(j).copied().unwrap_or(b);
        let next = nx.min(ny);
        if lx && ly {
            total += next - pos;
        }
        if next >= b {
            break;
        }
        pos = next;
        if nx == next {
            lx = !lx;
            i += 1;
        }
        if ny == next {
            ly = !ly;
            j += 1;
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PWM su un canale: periodo `p` campioni, `h` campioni alti, `n` periodi.
    fn pwm_samples(p: usize, h: usize, n: usize, bit: u8) -> Vec<u8> {
        (0..p * n).map(|i| if i % p < h { 1 << bit } else { 0 }).collect()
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
        // Colonne [0,2) [2,4) [4,6): fronti interni, livello iniziale, campioni alti.
        let cols = ch.scan_columns(&[0, 2, 4, 6]);
        assert_eq!(cols[0], Column { edges: 1, level: false, high: 1 });
        assert_eq!(cols[1], Column { edges: 1, level: true, high: 1 });
        assert_eq!(cols[2], Column { edges: 1, level: false, high: 1 });
    }

    #[test]
    fn high_samples_matches_brute_force() {
        let data: Vec<u8> = (0..500u32).map(|i| ((i * 7919 % 13 < 5) as u8) | (((i / 37) % 2) as u8) << 1).collect();
        let c = Capture::from_samples(1.0, &data);
        for ch in 0..2 {
            for (a, b) in [(0, 500), (3, 17), (100, 101), (250, 499), (0, 1), (37, 74)] {
                let brute = data[a..b].iter().filter(|&&x| x & (1 << ch) != 0).count() as u64;
                assert_eq!(c.channels[ch].high_samples(a as u64, b as u64), brute, "ch{ch} {a}..{b}");
            }
        }
    }

    #[test]
    fn scan_columns_matches_brute_force() {
        let data: Vec<u8> = (0..997u32).map(|i| ((i * 7919 % 11 < 4) as u8) | (((i / 23) % 2) as u8) << 1).collect();
        let c = Capture::from_samples(1.0, &data);
        for ch in 0..2 {
            let chan = &c.channels[ch];
            for step in [1u64, 3, 7, 50, 200] {
                let bounds: Vec<u64> = (0..=997 / step).map(|i| i * step).collect();
                for (w, col) in bounds.windows(2).zip(chan.scan_columns(&bounds)) {
                    let (a, b) = (w[0] as usize, w[1] as usize);
                    let bit = |i: usize| data[i] & (1 << ch) != 0;
                    let edges = (a + 1..b).filter(|&i| bit(i) != bit(i - 1)).count();
                    let high = (a..b).filter(|&i| bit(i)).count() as u64;
                    assert_eq!(col, Column { edges, level: bit(a), high }, "ch{ch} {a}..{b}");
                }
            }
        }
    }

    #[test]
    fn block_scan_matches_exact_scan() {
        let data: Vec<u8> = (0..50_000u32).map(|i| ((i / 300) % 2 == 0 && i % 7 < 3) as u8).collect();
        let c = Capture::from_samples(1.0, &data);
        let ch = &c.channels[0];
        let blk: Vec<usize> = (0..=48).step_by(3).collect();
        let smp: Vec<u64> = blk.iter().map(|&b| b as u64 * BLOCK).collect();
        for (x, y) in ch.scan_blocks(&blk).iter().zip(ch.scan_columns(&smp)) {
            assert_eq!(x.high, y.high);
            // Il livello conta solo per le colonne senza fronti.
            if x.edges == 0 {
                assert_eq!(y.edges, 0);
                assert_eq!(x.level, y.level);
            }
        }
    }

    #[test]
    fn pwm_stats() {
        // 20 kHz a 4 MHz = 200 campioni di periodo, duty 57,5% = 115 campioni.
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
        // Due tratti: duty 25% poi 75%.
        let mut data = pwm_samples(100, 25, 100, 0);
        data.extend(pwm_samples(100, 75, 100, 0));
        let c = Capture::from_samples(1e6, &data);
        let s = duty_series(&c.channels[0], c.rate, c.len, 0.001);
        assert_eq!(s.len(), 20);
        assert!((s[0][1] - 25.0).abs() < 1e-9);
        assert!((s[19][1] - 75.0).abs() < 1e-9);
    }

    /// Prestazioni: 10 milioni di fronti (clock a 1 MHz per 5 s a 24 MHz).
    /// Misure e un "frame" di 2400 colonne devono restare nell'ordine dei ms.
    #[test]
    fn big_capture_is_fast() {
        let rate = 24e6;
        let len = 120_000_000u64;
        let edges: Vec<u64> = (1..10_000_000u64).map(|k| k * 12).collect(); // periodo 24, duty 50%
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
        // Il duty di ogni colonna e' 50%.
        for (w, c) in bounds.windows(2).zip(&cols) {
            let col_len = ((w[1] - w[0]) as u64 * BLOCK) as f64;
            assert!((c.high as f64 / col_len - 0.5).abs() < 0.01);
        }
        eprintln!("misure: {t_stats:?}, frame: {t_frame:?}");
        if !cfg!(debug_assertions) {
            assert!(t_stats.as_millis() < 50, "misure lente: {t_stats:?}");
            assert!(t_frame.as_micros() < 500, "frame lento: {t_frame:?}");
        }
    }

    #[test]
    fn overlap() {
        // canale 0 alto in [2,6), canale 1 alto in [4,8)
        let data: Vec<u8> = (0..10u8)
            .map(|i| (((2..6).contains(&i)) as u8) | ((((4..8).contains(&i)) as u8) << 1))
            .collect();
        let c = Capture::from_samples(1.0, &data);
        assert_eq!(overlap_samples(&c.channels[0], &c.channels[1], 0, 10), 2);
        assert_eq!(overlap_samples(&c.channels[0], &c.channels[2], 0, 10), 0);
    }
}
