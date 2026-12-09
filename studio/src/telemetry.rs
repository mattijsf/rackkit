// SPDX-License-Identifier: MPL-2.0

//! Lock-free audio telemetry, peak/RMS metering, oscilloscope capture, FFT spectrum analysis,
//! scrolling level/stereo history, dBFS distribution histograms, 1/3-octave EQ diff, and
//! log-frequency spectrogram buffers.

use std::collections::VecDeque;
use std::f32::consts::TAU;
use std::sync::Arc;

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

/// Fixed chunk size (in stereo frames) sent from the audio thread to the UI thread.
pub(crate) const TELEMETRY_FRAMES: usize = 256;
/// History length in stereo frames kept on the UI thread for scope & FFT.
pub(crate) const HISTORY_FRAMES: usize = 4096;
/// FFT window size for the spectrum analyzer.
pub(crate) const FFT_SIZE: usize = 2048;
/// Floor in dBFS for meters and spectrum plots.
pub(crate) const FLOOR_DB: f32 = -90.0;

/// Target update rate for scrolling over-time history & spectrogram columns (60 Hz for smooth animation).
pub(crate) const HISTORY_RATE_HZ: f32 = 60.0;
/// Maximum scrolling time-history snapshots (20 seconds at 60 Hz).
pub(crate) const MAX_HISTORY_POINTS: usize = 1200;
/// Width (time columns) of the scrolling spectrogram buffer (8 seconds at 60 Hz).
pub(crate) const SPECTRO_COLS: usize = 480;
/// Vertical log-frequency bins of the scrolling spectrogram.
pub(crate) const SPECTRO_ROWS: usize = 64;
/// Number of 1-dB bins in the loudness distribution histogram (`-60` to `+3 dBFS`).
pub(crate) const HIST_BINS: usize = 64;
/// Lower bound of the loudness distribution histogram in dBFS.
pub(crate) const HIST_MIN_DB: f32 = -60.0;

/// Standard 31-band ISO 1/3-octave center frequencies (`20 Hz` to `20 kHz`).
pub(crate) const ISO_BANDS_HZ: [f32; 31] = [
    20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0,
    500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0, 6300.0,
    8000.0, 10_000.0, 12_500.0, 16_000.0, 20_000.0,
];

/// One fixed-size, stack-allocated telemetry block pushed over `rtrb` from the audio thread.
#[derive(Clone)]
pub(crate) struct TelemetryBlock {
    pub(crate) frames: usize,
    pub(crate) dry_l: [f32; TELEMETRY_FRAMES],
    pub(crate) dry_r: [f32; TELEMETRY_FRAMES],
    pub(crate) wet_l: [f32; TELEMETRY_FRAMES],
    pub(crate) wet_r: [f32; TELEMETRY_FRAMES],
    pub(crate) dsp_micros: f32,
    pub(crate) budget_micros: f32,
    pub(crate) non_finite_detected: bool,
    pub(crate) file_frame: usize,
    pub(crate) file_finished: bool,
}

impl Default for TelemetryBlock {
    fn default() -> Self {
        Self {
            frames: 0,
            dry_l: [0.0; TELEMETRY_FRAMES],
            dry_r: [0.0; TELEMETRY_FRAMES],
            wet_l: [0.0; TELEMETRY_FRAMES],
            wet_r: [0.0; TELEMETRY_FRAMES],
            dsp_micros: 0.0,
            budget_micros: 0.0,
            non_finite_detected: false,
            file_frame: 0,
            file_finished: false,
        }
    }
}

/// One ~33 ms snapshot for scrolling loudness, gain-delta, and stereo-width timelines.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HistoryPoint {
    pub(crate) dry_rms_db: f32,
    pub(crate) dry_peak_db: f32,
    pub(crate) wet_rms_db: f32,
    pub(crate) wet_peak_db: f32,
    pub(crate) gain_delta_db: f32,
    pub(crate) wet_corr: f32,
    pub(crate) dry_width: f32,
    pub(crate) wet_width: f32,
}

impl Default for HistoryPoint {
    fn default() -> Self {
        Self {
            dry_rms_db: FLOOR_DB,
            dry_peak_db: FLOOR_DB,
            wet_rms_db: FLOOR_DB,
            wet_peak_db: FLOOR_DB,
            gain_delta_db: 0.0,
            wet_corr: 1.0,
            dry_width: 0.0,
            wet_width: 0.0,
        }
    }
}

/// Accumulator for one ~33 ms history bucket on the UI thread.
#[derive(Debug, Clone, Default)]
struct BucketAccum {
    elapsed_secs: f32,
    count: usize,
    dry_sq: f64,
    wet_sq: f64,
    dry_peak: f32,
    wet_peak: f32,
    dry_mid_sq: f64,
    dry_side_sq: f64,
    wet_mid_sq: f64,
    wet_side_sq: f64,
    wet_ll: f64,
    wet_rr: f64,
    wet_lr: f64,
}

impl BucketAccum {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn ingest(&mut self, block: &TelemetryBlock, n: usize, dt: f32) {
        self.elapsed_secs += dt;
        self.count += n;
        for i in 0..n {
            let dl = block.dry_l[i];
            let dr = block.dry_r[i];
            let wl = block.wet_l[i];
            let wr = block.wet_r[i];
            self.dry_peak = self.dry_peak.max(dl.abs()).max(dr.abs());
            self.wet_peak = self.wet_peak.max(wl.abs()).max(wr.abs());
            self.dry_sq +=
                f64::midpoint(f64::from(dl) * f64::from(dl), f64::from(dr) * f64::from(dr));
            self.wet_sq +=
                f64::midpoint(f64::from(wl) * f64::from(wl), f64::from(wr) * f64::from(wr));

            let dm = f64::midpoint(f64::from(dl), f64::from(dr));
            let ds = 0.5 * (f64::from(dl) - f64::from(dr));
            self.dry_mid_sq += dm * dm;
            self.dry_side_sq += ds * ds;

            let wm = f64::midpoint(f64::from(wl), f64::from(wr));
            let ws = 0.5 * (f64::from(wl) - f64::from(wr));
            self.wet_mid_sq += wm * wm;
            self.wet_side_sq += ws * ws;
            self.wet_ll += f64::from(wl) * f64::from(wl);
            self.wet_rr += f64::from(wr) * f64::from(wr);
            self.wet_lr += f64::from(wl) * f64::from(wr);
        }
    }

    fn finish(&mut self) -> HistoryPoint {
        let inv = 1.0 / self.count.max(1) as f64;
        let dry_rms = (self.dry_sq * inv).sqrt() as f32;
        let wet_rms = (self.wet_sq * inv).sqrt() as f32;
        let dry_rms_db = linear_to_db(dry_rms);
        let wet_rms_db = linear_to_db(wet_rms);
        let dry_peak_db = linear_to_db(self.dry_peak);
        let wet_peak_db = linear_to_db(self.wet_peak);

        let gain_delta_db = if dry_rms_db > -72.0 || wet_rms_db > -72.0 {
            (wet_rms_db - dry_rms_db).clamp(-24.0, 24.0)
        } else {
            0.0
        };

        let denom = (self.wet_ll * self.wet_rr).sqrt();
        let wet_corr = if denom > 1e-12 {
            (self.wet_lr / denom).clamp(-1.0, 1.0) as f32
        } else {
            1.0
        };

        let dm = (self.dry_mid_sq * inv).sqrt();
        let ds = (self.dry_side_sq * inv).sqrt();
        let dry_width = if dm + ds > 1e-7 {
            (ds / (dm + ds)).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };

        let wm = (self.wet_mid_sq * inv).sqrt();
        let ws = (self.wet_side_sq * inv).sqrt();
        let wet_width = if wm + ws > 1e-7 {
            (ws / (wm + ws)).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };

        self.reset();
        HistoryPoint {
            dry_rms_db,
            dry_peak_db,
            wet_rms_db,
            wet_peak_db,
            gain_delta_db,
            wet_corr,
            dry_width,
            wet_width,
        }
    }
}

/// Rolling loudness distribution histogram (`-60` to `+3 dBFS`, 1 dB per bin) for Dry vs Wet.
#[derive(Debug, Clone)]
pub(crate) struct LevelHistogram {
    pub(crate) dry_bins: [f32; HIST_BINS],
    pub(crate) wet_bins: [f32; HIST_BINS],
    pub(crate) dry_crest_db: f32,
    pub(crate) wet_crest_db: f32,
    pub(crate) samples_accumulated: u64,
}

impl Default for LevelHistogram {
    fn default() -> Self {
        Self {
            dry_bins: [0.0; HIST_BINS],
            wet_bins: [0.0; HIST_BINS],
            dry_crest_db: 0.0,
            wet_crest_db: 0.0,
            samples_accumulated: 0,
        }
    }
}

impl LevelHistogram {
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    fn record(&mut self, pt: &HistoryPoint) {
        // Gentle exponential forgetting (~12 s half-life at 60 Hz) so parameter changes stay responsive.
        const DECAY: f32 = 0.999;
        if pt.dry_rms_db <= -70.0 && pt.wet_rms_db <= -70.0 {
            return;
        }
        for b in &mut self.dry_bins {
            *b *= DECAY;
        }
        for b in &mut self.wet_bins {
            *b *= DECAY;
        }
        if pt.dry_rms_db > -70.0 {
            let idx = db_to_hist_bin(pt.dry_rms_db);
            self.dry_bins[idx] += 1.0;
            let crest = (pt.dry_peak_db - pt.dry_rms_db).clamp(0.0, 36.0);
            self.dry_crest_db = if self.samples_accumulated == 0 {
                crest
            } else {
                self.dry_crest_db * 0.94 + crest * 0.06
            };
        }
        if pt.wet_rms_db > -70.0 {
            let idx = db_to_hist_bin(pt.wet_rms_db);
            self.wet_bins[idx] += 1.0;
            let crest = (pt.wet_peak_db - pt.wet_rms_db).clamp(0.0, 36.0);
            self.wet_crest_db = if self.samples_accumulated == 0 {
                crest
            } else {
                self.wet_crest_db * 0.94 + crest * 0.06
            };
        }
        self.samples_accumulated += 1;
    }

    /// Computes weighted median dBFS for the given histogram bin array, if non-empty.
    pub(crate) fn median_db(bins: &[f32; HIST_BINS]) -> Option<f32> {
        let total: f32 = bins.iter().sum();
        if total <= 1e-4 {
            return None;
        }
        let half = total * 0.5;
        let mut acc = 0.0;
        for (i, &w) in bins.iter().enumerate() {
            acc += w;
            if acc >= half {
                return Some(HIST_MIN_DB + i as f32 + 0.5);
            }
        }
        Some(HIST_MIN_DB + HIST_BINS as f32 - 0.5)
    }
}

fn db_to_hist_bin(db: f32) -> usize {
    ((db - HIST_MIN_DB).floor() as isize).clamp(0, HIST_BINS as isize - 1) as usize
}

/// Ballistic meter readings for one mono channel.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ChannelMeter {
    pub(crate) peak_db: f32,
    pub(crate) rms_db: f32,
    pub(crate) hold_db: f32,
    pub(crate) hold_ttl: f32,
    pub(crate) clipped: bool,
    pub(crate) raw_max: f32,
}

impl Default for ChannelMeter {
    fn default() -> Self {
        Self {
            peak_db: FLOOR_DB,
            rms_db: FLOOR_DB,
            hold_db: FLOOR_DB,
            hold_ttl: 0.0,
            clipped: false,
            raw_max: 0.0,
        }
    }
}

impl ChannelMeter {
    fn update(&mut self, samples: &[f32], dt_secs: f32) {
        if samples.is_empty() {
            return;
        }
        let mut peak = 0.0_f32;
        let mut sum_sq = 0.0_f32;
        for &s in samples {
            let a = s.abs();
            if a > peak {
                peak = a;
            }
            sum_sq += s * s;
        }
        let rms = (sum_sq / samples.len() as f32).sqrt();
        if peak > 1.0 {
            self.clipped = true;
        }
        if peak > self.raw_max {
            self.raw_max = peak;
        }
        let new_peak_db = linear_to_db(peak);
        let new_rms_db = linear_to_db(rms);

        let decay = 36.0 * dt_secs;
        self.peak_db = if new_peak_db >= self.peak_db {
            new_peak_db
        } else {
            (self.peak_db - decay).max(new_peak_db).max(FLOOR_DB)
        };
        let rms_alpha = (1.0 - (-dt_secs / 0.08).exp()).clamp(0.05, 1.0);
        self.rms_db += (new_rms_db - self.rms_db) * rms_alpha;

        if new_peak_db >= self.hold_db {
            self.hold_db = new_peak_db;
            self.hold_ttl = 1.5;
        } else if self.hold_ttl > 0.0 {
            self.hold_ttl = (self.hold_ttl - dt_secs).max(0.0);
        } else {
            self.hold_db = (self.hold_db - 18.0 * dt_secs).max(self.peak_db);
        }
    }

    pub(crate) fn clear_clip(&mut self) {
        self.clipped = false;
        self.raw_max = 0.0;
        self.hold_db = self.peak_db;
    }
}

/// Stereo pair of channel meters.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct StereoMeter {
    pub(crate) left: ChannelMeter,
    pub(crate) right: ChannelMeter,
}

impl StereoMeter {
    pub(crate) fn clear_clip(&mut self) {
        self.left.clear_clip();
        self.right.clear_clip();
    }

    pub(crate) fn clipped(&self) -> bool {
        self.left.clipped || self.right.clipped
    }
}

/// Real-time CPU statistics from the audio callback.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CpuTelemetry {
    pub(crate) load_pct_ema: f32,
    pub(crate) load_pct_peak: f32,
    pub(crate) dsp_micros_ema: f32,
    pub(crate) budget_micros: f32,
    pub(crate) overruns: u64,
}

/// UI-side telemetry consumer, waveform history, FFT spectrum, and over-time histograms.
pub(crate) struct TelemetryAnalyzer {
    pub(crate) dry_meter: StereoMeter,
    pub(crate) wet_meter: StereoMeter,
    pub(crate) cpu: CpuTelemetry,
    pub(crate) non_finite_alert: bool,
    pub(crate) file_frame: usize,
    pub(crate) file_finished: bool,
    pub(crate) frozen: bool,
    pub(crate) dry_l: VecDeque<f32>,
    pub(crate) dry_r: VecDeque<f32>,
    pub(crate) wet_l: VecDeque<f32>,
    pub(crate) wet_r: VecDeque<f32>,
    pub(crate) dry_spectrum_db: Vec<f32>,
    pub(crate) wet_spectrum_db: Vec<f32>,
    pub(crate) wet_spectrum_peak_db: Vec<f32>,
    /// Scrolling 30 Hz loudness / gain-delta / stereo-width timeline.
    pub(crate) history: VecDeque<HistoryPoint>,
    /// Rolling dBFS loudness distribution histogram (Dry vs Wet).
    pub(crate) histogram: LevelHistogram,
    /// 31-band 1/3-octave smoothed `Wet − Dry` spectral delta in dB.
    pub(crate) band_diff_db: [f32; 31],
    /// Peak-hold excursion for each 1/3-octave band.
    pub(crate) band_diff_peak_db: [f32; 31],
    /// Scrolling log-frequency Wet spectrogram columns (`SPECTRO_COLS × SPECTRO_ROWS`, dBFS).
    pub(crate) spectro_wet: VecDeque<[f32; SPECTRO_ROWS]>,
    /// Scrolling log-frequency `Wet − Dry` diff spectrogram columns (dB).
    pub(crate) spectro_diff: VecDeque<[f32; SPECTRO_ROWS]>,
    /// Incremented whenever spectrogram columns change so textures upload lazily.
    pub(crate) spectro_revision: u64,
    /// Monotonic count of `history` entries pushed (starts at `MAX_HISTORY_POINTS` so
    /// `history_seq - count` never saturates to 0 and keeps decimation buckets phase-locked).
    pub(crate) history_seq: u64,
    /// Monotonic count of dry frames received (used by `LiveProbeRuntime` to consume new chunks).
    pub(crate) total_frames_received: u64,

    bucket: BucketAccum,
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    fft_scratch: Vec<Complex<f32>>,
    fft_buf: Vec<Complex<f32>>,
    blocks_since_fft: usize,
    /// Consecutive digital-silence frames received (skips FFTs once `>= FFT_SIZE`).
    silent_frames: usize,
    /// Consecutive silent 60 Hz history/spectrogram buckets pushed (stops churn once scrolled clear).
    silent_buckets: usize,
}

impl TelemetryAnalyzer {
    pub(crate) fn new() -> Self {
        let mut planner = FftPlanner::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);
        let scratch_len = fft.get_inplace_scratch_len();
        let window = (0..FFT_SIZE)
            .map(|i| 0.5 * (1.0 - (TAU * i as f32 / FFT_SIZE as f32).cos()))
            .collect();
        let bins = FFT_SIZE / 2 + 1;
        Self {
            dry_meter: StereoMeter::default(),
            wet_meter: StereoMeter::default(),
            cpu: CpuTelemetry::default(),
            non_finite_alert: false,
            file_frame: 0,
            file_finished: false,
            frozen: false,
            dry_l: VecDeque::from(vec![0.0; HISTORY_FRAMES]),
            dry_r: VecDeque::from(vec![0.0; HISTORY_FRAMES]),
            wet_l: VecDeque::from(vec![0.0; HISTORY_FRAMES]),
            wet_r: VecDeque::from(vec![0.0; HISTORY_FRAMES]),
            dry_spectrum_db: vec![FLOOR_DB; bins],
            wet_spectrum_db: vec![FLOOR_DB; bins],
            wet_spectrum_peak_db: vec![FLOOR_DB; bins],
            history: VecDeque::from(vec![HistoryPoint::default(); MAX_HISTORY_POINTS]),
            histogram: LevelHistogram::default(),
            band_diff_db: [0.0; 31],
            band_diff_peak_db: [0.0; 31],
            spectro_wet: VecDeque::from(vec![[FLOOR_DB; SPECTRO_ROWS]; SPECTRO_COLS]),
            spectro_diff: VecDeque::from(vec![[0.0; SPECTRO_ROWS]; SPECTRO_COLS]),
            spectro_revision: 1,
            history_seq: MAX_HISTORY_POINTS as u64,
            total_frames_received: 0,
            bucket: BucketAccum::default(),
            fft,
            window,
            fft_scratch: vec![Complex::new(0.0, 0.0); scratch_len],
            fft_buf: vec![Complex::new(0.0, 0.0); FFT_SIZE],
            blocks_since_fft: 0,
            silent_frames: FFT_SIZE,
            silent_buckets: MAX_HISTORY_POINTS,
        }
    }

    /// True while audio tails, meters, or scrolling history/spectrogram still have visible motion.
    pub(crate) fn has_active_visuals(&self) -> bool {
        if self.frozen {
            return false;
        }
        self.silent_buckets < MAX_HISTORY_POINTS
            || self.dry_meter.left.peak_db > -80.0
            || self.dry_meter.right.peak_db > -80.0
            || self.wet_meter.left.peak_db > -80.0
            || self.wet_meter.right.peak_db > -80.0
    }

    /// Drains all available telemetry blocks from the audio thread and updates meters/FFT/history.
    pub(crate) fn drain(
        &mut self,
        consumer: &mut rtrb::Consumer<TelemetryBlock>,
        sample_rate: u32,
    ) {
        let mut received = 0usize;
        let mut fft_budget = 1usize;
        while let Ok(block) = consumer.pop() {
            if self.ingest_block_inner(&block, sample_rate, &mut fft_budget) {
                received += 1;
            }
        }
        if received > 0 && !self.frozen && self.blocks_since_fft > 0 {
            self.blocks_since_fft = 0;
            if self.silent_frames >= FFT_SIZE {
                self.decay_silent_spectrum();
            } else if fft_budget > 0 {
                self.recompute_spectrum(sample_rate);
            }
        }
    }

    /// Processes a single telemetry block; exposed internally for deterministic unit tests.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn ingest_block(&mut self, block: &TelemetryBlock, sample_rate: u32) -> bool {
        let mut fft_budget = usize::MAX;
        self.ingest_block_inner(block, sample_rate, &mut fft_budget)
    }

    fn ingest_block_inner(
        &mut self,
        block: &TelemetryBlock,
        sample_rate: u32,
        fft_budget: &mut usize,
    ) -> bool {
        let n = block.frames.min(TELEMETRY_FRAMES);
        if n == 0 {
            return false;
        }
        let sr = sample_rate.max(1) as f32;
        let dt = n as f32 / sr;
        self.dry_meter.left.update(&block.dry_l[..n], dt);
        self.dry_meter.right.update(&block.dry_r[..n], dt);
        self.wet_meter.left.update(&block.wet_l[..n], dt);
        self.wet_meter.right.update(&block.wet_r[..n], dt);
        self.file_frame = block.file_frame;
        if block.file_finished {
            self.file_finished = true;
        }
        if block.non_finite_detected {
            self.non_finite_alert = true;
        }
        if block.budget_micros > 0.0 {
            let pct = (block.dsp_micros / block.budget_micros) * 100.0;
            self.cpu.budget_micros = block.budget_micros;
            self.cpu.dsp_micros_ema = self.cpu.dsp_micros_ema * 0.9 + block.dsp_micros * 0.1;
            self.cpu.load_pct_ema = self.cpu.load_pct_ema * 0.9 + pct * 0.1;
            if pct > self.cpu.load_pct_peak {
                self.cpu.load_pct_peak = pct;
            } else {
                self.cpu.load_pct_peak = (self.cpu.load_pct_peak - 5.0 * dt).max(pct);
            }
            if block.dsp_micros > block.budget_micros {
                self.cpu.overruns += 1;
            }
        }
        if !self.frozen {
            let block_silent = block_is_silent(block, n);
            if block_silent {
                self.silent_frames = self.silent_frames.saturating_add(n);
            } else {
                self.silent_frames = 0;
            }

            push_history(&mut self.dry_l, &block.dry_l[..n]);
            push_history(&mut self.dry_r, &block.dry_r[..n]);
            push_history(&mut self.wet_l, &block.wet_l[..n]);
            push_history(&mut self.wet_r, &block.wet_r[..n]);
            self.total_frames_received = self.total_frames_received.saturating_add(n as u64);
            self.blocks_since_fft += 1;

            self.bucket.ingest(block, n, dt);
            if self.bucket.elapsed_secs >= 1.0 / HISTORY_RATE_HZ {
                let point = self.bucket.finish();
                let fft_window_silent = self.silent_frames >= FFT_SIZE;
                if fft_window_silent && self.silent_buckets >= MAX_HISTORY_POINTS {
                    // Entire visible history & spectrogram is already flat silence: skip churn.
                    self.blocks_since_fft = 0;
                    return true;
                }
                if self.history.len() >= MAX_HISTORY_POINTS {
                    self.history.pop_front();
                }
                self.history.push_back(point);
                self.history_seq = self.history_seq.wrapping_add(1);
                self.histogram.record(&point);

                if fft_window_silent {
                    self.decay_silent_spectrum();
                    self.push_silent_spectrogram_column();
                    self.silent_buckets = self.silent_buckets.saturating_add(1);
                } else {
                    self.silent_buckets = 0;
                    if *fft_budget > 0 {
                        *fft_budget -= 1;
                        self.recompute_spectrum(sample_rate);
                    }
                    self.push_spectrogram_column(sample_rate);
                }
                self.blocks_since_fft = 0;
            }
        }
        true
    }

    pub(crate) fn copy_dry_since(
        &self,
        last_seq: u64,
        max_frames: usize,
        out_l: &mut Vec<f32>,
        out_r: &mut Vec<f32>,
    ) -> usize {
        let delta = self.total_frames_received.saturating_sub(last_seq) as usize;
        let available = self.dry_l.len().min(self.dry_r.len());
        let count = delta.min(max_frames).min(available);
        out_l.clear();
        out_r.clear();
        if count == 0 {
            return 0;
        }
        let start = available - count;
        out_l.extend(self.dry_l.iter().skip(start).copied());
        out_r.extend(self.dry_r.iter().skip(start).copied());
        count
    }

    pub(crate) fn clear_alerts(&mut self) {
        self.dry_meter.clear_clip();
        self.wet_meter.clear_clip();
        self.non_finite_alert = false;
        self.cpu.overruns = 0;
        self.cpu.load_pct_peak = self.cpu.load_pct_ema;
        self.wet_spectrum_peak_db.fill(FLOOR_DB);
        self.band_diff_peak_db.fill(0.0);
        self.histogram.clear();
    }

    pub(crate) fn clear_history(&mut self) {
        self.clear_alerts();
        self.history.clear();
        self.history
            .resize(MAX_HISTORY_POINTS, HistoryPoint::default());
        self.band_diff_db.fill(0.0);
        self.spectro_wet.clear();
        self.spectro_wet
            .resize(SPECTRO_COLS, [FLOOR_DB; SPECTRO_ROWS]);
        self.spectro_diff.clear();
        self.spectro_diff.resize(SPECTRO_COLS, [0.0; SPECTRO_ROWS]);
        self.spectro_revision = self.spectro_revision.wrapping_add(1);
        self.silent_buckets = MAX_HISTORY_POINTS;
    }

    /// Zero-FFT fast path when the full 2048-sample FFT window is silent.
    fn decay_silent_spectrum(&mut self) {
        for i in 0..self.dry_spectrum_db.len() {
            self.dry_spectrum_db[i] =
                (self.dry_spectrum_db[i] * 0.65 + FLOOR_DB * 0.35).max(FLOOR_DB);
            self.wet_spectrum_db[i] =
                (self.wet_spectrum_db[i] * 0.65 + FLOOR_DB * 0.35).max(FLOOR_DB);
            self.wet_spectrum_peak_db[i] =
                (self.wet_spectrum_peak_db[i] - 0.35).max(self.wet_spectrum_db[i]);
        }
        for i in 0..self.band_diff_db.len() {
            self.band_diff_db[i] *= 0.72;
            self.band_diff_peak_db[i] *= 0.96;
        }
    }

    fn push_silent_spectrogram_column(&mut self) {
        if self.spectro_wet.len() >= SPECTRO_COLS {
            self.spectro_wet.pop_front();
        }
        self.spectro_wet.push_back([FLOOR_DB; SPECTRO_ROWS]);
        if self.spectro_diff.len() >= SPECTRO_COLS {
            self.spectro_diff.pop_front();
        }
        self.spectro_diff.push_back([0.0; SPECTRO_ROWS]);
        self.spectro_revision = self.spectro_revision.wrapping_add(1);
    }

    fn recompute_spectrum(&mut self, sample_rate: u32) {
        let dry_bins = self.compute_mono_fft(&self.dry_l.clone(), &self.dry_r.clone());
        let wet_bins = self.compute_mono_fft(&self.wet_l.clone(), &self.wet_r.clone());
        for (i, (&d, &w)) in dry_bins.iter().zip(&wet_bins).enumerate() {
            self.dry_spectrum_db[i] = self.dry_spectrum_db[i] * 0.65 + d * 0.35;
            self.wet_spectrum_db[i] = self.wet_spectrum_db[i] * 0.65 + w * 0.35;
            if self.wet_spectrum_db[i] > self.wet_spectrum_peak_db[i] {
                self.wet_spectrum_peak_db[i] = self.wet_spectrum_db[i];
            } else {
                self.wet_spectrum_peak_db[i] =
                    (self.wet_spectrum_peak_db[i] - 0.35).max(self.wet_spectrum_db[i]);
            }
        }
        self.update_iso_band_diffs(sample_rate);
    }

    fn update_iso_band_diffs(&mut self, sample_rate: u32) {
        if sample_rate == 0 {
            return;
        }
        let max_hz = (sample_rate as f32 * 0.5).min(20_000.0);
        let half_step = 2.0_f32.powf(1.0 / 6.0); // ±1/6 octave around each 1/3-octave center.
        for (i, &center) in ISO_BANDS_HZ.iter().enumerate() {
            if center > max_hz {
                self.band_diff_db[i] *= 0.85;
                self.band_diff_peak_db[i] *= 0.9;
                continue;
            }
            let lo = (center / half_step).max(15.0);
            let hi = (center * half_step).min(max_hz);
            let dry = sample_band_db(&self.dry_spectrum_db, sample_rate, lo, hi);
            let wet = sample_band_db(&self.wet_spectrum_db, sample_rate, lo, hi);
            let target = if dry > -74.0 || wet > -74.0 {
                (wet - dry).clamp(-18.0, 18.0)
            } else {
                0.0
            };
            self.band_diff_db[i] = self.band_diff_db[i] * 0.72 + target * 0.28;
            let cur = self.band_diff_db[i];
            if cur.abs() > self.band_diff_peak_db[i].abs() {
                self.band_diff_peak_db[i] = cur;
            } else {
                self.band_diff_peak_db[i] *= 0.96;
            }
        }
    }

    fn push_spectrogram_column(&mut self, sample_rate: u32) {
        let min_hz = 20.0_f32;
        let max_hz = (sample_rate.max(2000) as f32 * 0.5).min(20_000.0);
        let mut wet_col = [FLOOR_DB; SPECTRO_ROWS];
        let mut diff_col = [0.0_f32; SPECTRO_ROWS];

        for row in 0..SPECTRO_ROWS {
            let t0 = row as f32 / SPECTRO_ROWS as f32;
            let t1 = (row + 1) as f32 / SPECTRO_ROWS as f32;
            let lo = min_hz * (max_hz / min_hz).powf(t0);
            let hi = min_hz * (max_hz / min_hz).powf(t1);
            let dry = sample_band_db(&self.dry_spectrum_db, sample_rate, lo, hi);
            let wet = sample_band_db(&self.wet_spectrum_db, sample_rate, lo, hi);
            wet_col[row] = wet;
            diff_col[row] = if dry > -74.0 || wet > -74.0 {
                (wet - dry).clamp(-18.0, 18.0)
            } else {
                0.0
            };
        }

        if self.spectro_wet.len() >= SPECTRO_COLS {
            self.spectro_wet.pop_front();
        }
        self.spectro_wet.push_back(wet_col);

        if self.spectro_diff.len() >= SPECTRO_COLS {
            self.spectro_diff.pop_front();
        }
        self.spectro_diff.push_back(diff_col);
        self.spectro_revision = self.spectro_revision.wrapping_add(1);
    }

    fn compute_mono_fft(&mut self, left: &VecDeque<f32>, right: &VecDeque<f32>) -> Vec<f32> {
        let len = left.len().min(right.len());
        let start = len.saturating_sub(FFT_SIZE);
        for i in 0..FFT_SIZE {
            let idx = start + i;
            let mono = if idx < len {
                f32::midpoint(left[idx], right[idx])
            } else {
                0.0
            };
            self.fft_buf[i] = Complex::new(mono * self.window[i], 0.0);
        }
        self.fft
            .process_with_scratch(&mut self.fft_buf, &mut self.fft_scratch);
        // Coherent gain of Hann window is 0.5; multiply by 2/N for single-sided amplitude.
        let norm = 4.0 / FFT_SIZE as f32;
        let bins = FFT_SIZE / 2 + 1;
        let mut out = Vec::with_capacity(bins);
        for bin in self.fft_buf.iter().take(bins) {
            let mag = bin.norm() * norm;
            out.push(linear_to_db(mag));
        }
        out
    }
}

fn block_is_silent(block: &TelemetryBlock, n: usize) -> bool {
    const THRESH: f32 = 1e-6;
    for i in 0..n {
        if block.dry_l[i].abs() > THRESH
            || block.dry_r[i].abs() > THRESH
            || block.wet_l[i].abs() > THRESH
            || block.wet_r[i].abs() > THRESH
        {
            return false;
        }
    }
    true
}

fn sample_band_db(bins_db: &[f32], sample_rate: u32, lo_hz: f32, hi_hz: f32) -> f32 {
    if bins_db.len() < 2 || sample_rate == 0 {
        return FLOOR_DB;
    }
    let bin_hz = sample_rate as f32 / FFT_SIZE as f32;
    let b_start = (lo_hz / bin_hz).floor() as usize;
    let b_end = (hi_hz / bin_hz).ceil() as usize;
    if b_end > b_start + 1 && b_start < bins_db.len() {
        let end = b_end.min(bins_db.len() - 1);
        bins_db[b_start..=end]
            .iter()
            .copied()
            .fold(FLOOR_DB, f32::max)
    } else {
        let center_f = f32::midpoint(lo_hz, hi_hz) / bin_hz;
        let b0 = (center_f.floor() as usize).min(bins_db.len() - 1);
        let b1 = (b0 + 1).min(bins_db.len() - 1);
        let frac = (center_f - b0 as f32).clamp(0.0, 1.0);
        bins_db[b0] + (bins_db[b1] - bins_db[b0]) * frac
    }
}

fn push_history(deque: &mut VecDeque<f32>, samples: &[f32]) {
    for &s in samples {
        if deque.len() >= HISTORY_FRAMES {
            deque.pop_front();
        }
        deque.push_back(s);
    }
}

/// Converts linear amplitude to dBFS, floored at `FLOOR_DB`.
pub(crate) fn linear_to_db(amplitude: f32) -> f32 {
    if amplitude <= 1e-6 || !amplitude.is_finite() {
        FLOOR_DB
    } else {
        (20.0 * amplitude.log10()).max(FLOOR_DB)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_tracks_gain_delta_histogram_and_spectrogram() {
        let mut tel = TelemetryAnalyzer::new();
        let sr = 48_000u32;
        let mut phase = 0.0_f32;
        let step = TAU * 1000.0 / sr as f32;

        // Feed ~0.25s of 1 kHz sine where Wet is +6 dB hotter than Dry.
        for _ in 0..48 {
            let mut blk = TelemetryBlock {
                frames: TELEMETRY_FRAMES,
                ..TelemetryBlock::default()
            };
            for i in 0..TELEMETRY_FRAMES {
                let s = phase.sin() * 0.25;
                phase = (phase + step) % TAU;
                blk.dry_l[i] = s;
                blk.dry_r[i] = s;
                blk.wet_l[i] = s * 2.0;
                blk.wet_r[i] = s * 2.0;
            }
            tel.ingest_block(&blk, sr);
        }

        let last = tel.history.back().expect("history populated");
        assert!(
            (last.gain_delta_db - 6.02).abs() < 0.25,
            "expected ~+6 dB delta, got {}",
            last.gain_delta_db
        );
        assert!(tel.histogram.samples_accumulated >= 5);
        let dry_med = LevelHistogram::median_db(&tel.histogram.dry_bins).expect("dry median");
        let wet_med = LevelHistogram::median_db(&tel.histogram.wet_bins).expect("wet median");
        assert!(
            (wet_med - dry_med - 6.0).abs() <= 1.5,
            "histogram median shift: dry={dry_med}, wet={wet_med}"
        );
        // 1 kHz is index 17 in ISO_BANDS_HZ
        assert!(
            tel.band_diff_db[17] > 4.0,
            "expected positive EQ diff at 1 kHz, got {}",
            tel.band_diff_db[17]
        );
        assert!(tel.spectro_revision > 1);

        tel.clear_history();
        assert_eq!(tel.histogram.samples_accumulated, 0);
        assert!(LevelHistogram::median_db(&tel.histogram.wet_bins).is_none());
    }
}
