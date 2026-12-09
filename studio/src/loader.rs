// SPDX-License-Identifier: MPL-2.0

//! Off-UI-thread Lua plug-in loader, file watcher, audio decoder, and repeatable verifier.

#[cfg(target_arch = "wasm32")]
use std::cell::RefCell;
#[cfg(target_arch = "wasm32")]
use std::collections::VecDeque;
#[cfg(not(target_arch = "wasm32"))]
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc::{self, Receiver, Sender};
#[cfg(not(target_arch = "wasm32"))]
use std::thread;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use rackkit::graph::Engine;
use web_time::Instant;

use crate::engine_bridge::Plugin;
use crate::live_view::{build_compiled_probe, CompiledProbe};
#[cfg(not(target_arch = "wasm32"))]
use crate::sources::{decode_audio_file, DecodedAudio};
use crate::telemetry::linear_to_db;

/// Compilation metadata for a validated Lua effect at the active sample rate.
#[derive(Debug, Clone)]
pub(crate) struct CompileStats {
    pub(crate) instrs: usize,
    pub(crate) audio_instrs: usize,
    pub(crate) control_instrs: usize,
    pub(crate) block: usize,
    pub(crate) load_ms: f32,
}

/// Structured script refusal error returned when `Plugin::load` or `Plugin::build` rejects a script.
#[derive(Debug, Clone)]
pub(crate) struct RefusalError {
    pub(crate) message: String,
    pub(crate) line: Option<usize>,
    pub(crate) stage: &'static str,
}

/// Result of one rate/channel combination in the repeatable verification matrix.
#[derive(Debug, Clone)]
pub(crate) struct FormatCheck {
    pub(crate) sample_rate: u32,
    pub(crate) channels: usize,
    pub(crate) result: Result<(usize, usize), String>,
}

/// Ballpark single-effect CPU estimate for a target device class at 44.1 kHz stereo.
#[derive(Debug, Clone)]
pub(crate) struct PlatformEstimate {
    pub(crate) name: &'static str,
    pub(crate) est_pct: f64,
    pub(crate) budget_pct: f64,
    pub(crate) note: &'static str,
}

/// Repeatable verification & benchmark report for an effect at its current parameter values.
#[derive(Debug, Clone)]
pub(crate) struct VerifyReport {
    pub(crate) slot_id: u64,
    pub(crate) plugin_name: String,
    pub(crate) formats: Vec<FormatCheck>,
    pub(crate) core_pct: f64,
    pub(crate) realtime_x: f64,
    pub(crate) platforms: Vec<PlatformEstimate>,
    pub(crate) peak_db: f32,
    pub(crate) dc_offset: f32,
    pub(crate) non_finite: usize,
    pub(crate) block_exact: bool,
    pub(crate) error: Option<String>,
}

/// Jobs sent from the UI thread to the background worker.
pub(crate) enum WorkerJob {
    Compile {
        request_id: u64,
        slot_id: u64,
        source: String,
        sample_rate: u32,
        from_disk: bool,
    },
    Verify {
        slot_id: u64,
        source: String,
        values: Vec<f32>,
    },
    #[cfg(not(target_arch = "wasm32"))]
    DecodeAudio {
        path: PathBuf,
        target_sample_rate: u32,
    },
}

/// Successful compilation payload returned by the worker thread.
pub(crate) struct CompiledOutcome {
    pub(crate) plugin: Plugin,
    pub(crate) stats: CompileStats,
    pub(crate) probe: CompiledProbe,
}

/// Results sent back from the background worker to the UI thread.
pub(crate) enum WorkerResult {
    Compiled {
        request_id: u64,
        slot_id: u64,
        source: String,
        from_disk: bool,
        outcome: Result<Box<CompiledOutcome>, RefusalError>,
    },
    Verified(VerifyReport),
    #[cfg(not(target_arch = "wasm32"))]
    AudioDecoded {
        path: PathBuf,
        outcome: Result<DecodedAudio, String>,
    },
}

/// Handle to the background compilation/verification worker (threaded on native, queued on WASM).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct Worker {
    tx: Sender<WorkerJob>,
    rx: Receiver<WorkerResult>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Worker {
    pub(crate) fn spawn() -> Self {
        let (job_tx, job_rx) = mpsc::channel::<WorkerJob>();
        let (res_tx, res_rx) = mpsc::channel::<WorkerResult>();
        thread::Builder::new()
            .name("rackkit-studio-worker".into())
            .spawn(move || worker_loop(&job_rx, &res_tx))
            .expect("spawn rackkit-studio worker thread");
        Self {
            tx: job_tx,
            rx: res_rx,
        }
    }

    pub(crate) fn send(&self, job: WorkerJob) {
        let _ = self.tx.send(job);
    }

    pub(crate) fn poll(&self) -> Vec<WorkerResult> {
        let mut out = Vec::new();
        while let Ok(res) = self.rx.try_recv() {
            out.push(res);
        }
        out
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn worker_loop(jobs: &Receiver<WorkerJob>, results: &Sender<WorkerResult>) {
    while let Ok(job) = jobs.recv() {
        let _ = results.send(execute_job(job));
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) struct Worker {
    queue: RefCell<VecDeque<WorkerJob>>,
}

#[cfg(target_arch = "wasm32")]
impl Worker {
    pub(crate) fn spawn() -> Self {
        Self {
            queue: RefCell::new(VecDeque::new()),
        }
    }

    pub(crate) fn send(&self, job: WorkerJob) {
        let mut q = self.queue.borrow_mut();
        if let WorkerJob::Compile { slot_id, .. } = &job {
            let sid = *slot_id;
            q.retain(
                |existing| !matches!(existing, WorkerJob::Compile { slot_id: s, .. } if *s == sid),
            );
        }
        q.push_back(job);
    }

    pub(crate) fn poll(&self) -> Vec<WorkerResult> {
        // Process at most one queued job per animation frame so the UI renders smoothly.
        let next = self.queue.borrow_mut().pop_front();
        next.map_or_else(Vec::new, |job| vec![execute_job(job)])
    }
}

fn execute_job(job: WorkerJob) -> WorkerResult {
    match job {
        WorkerJob::Compile {
            request_id,
            slot_id,
            source,
            sample_rate,
            from_disk,
        } => {
            let outcome = compile_source(&source, sample_rate);
            WorkerResult::Compiled {
                request_id,
                slot_id,
                source,
                from_disk,
                outcome,
            }
        }
        WorkerJob::Verify {
            slot_id,
            source,
            values,
        } => {
            let report = run_verification(slot_id, &source, &values);
            WorkerResult::Verified(report)
        }
        #[cfg(not(target_arch = "wasm32"))]
        WorkerJob::DecodeAudio {
            path,
            target_sample_rate,
        } => {
            let outcome = decode_audio_file(&path, target_sample_rate);
            WorkerResult::AudioDecoded { path, outcome }
        }
    }
}

fn compile_source(source: &str, sample_rate: u32) -> Result<Box<CompiledOutcome>, RefusalError> {
    let started = Instant::now();
    let plugin = Plugin::load(source).map_err(|message| RefusalError {
        line: extract_error_line(&message),
        stage: classify_stage(&message),
        message,
    })?;
    let program = plugin
        .build(sample_rate, 2)
        .map_err(|message| RefusalError {
            line: extract_error_line(&message),
            stage: "Active Sample Rate Build",
            message: format!("at {sample_rate} Hz stereo: {message}"),
        })?;
    let stats = CompileStats {
        instrs: program.len(),
        audio_instrs: program.audio_len(),
        control_instrs: program.control_len(),
        block: program.block(),
        load_ms: started.elapsed().as_secs_f32() * 1000.0,
    };
    let heavy = stats.audio_instrs >= 350 && stats.block == 1;
    let probe = build_compiled_probe(source, sample_rate, heavy);
    Ok(Box::new(CompiledOutcome {
        plugin,
        stats,
        probe,
    }))
}

fn classify_stage(message: &str) -> &'static str {
    if message.contains("too long") {
        "Sandbox Timeout (3s limit)"
    } else if message.contains("KiB") {
        "Source Size Limit"
    } else if message.contains("plugin {") || message.contains("api") {
        "Metadata (plugin { })"
    } else if message.contains("parameter") || message.contains("preset") {
        "Parameters / Presets"
    } else if message.contains("widget")
        || message.contains("ui ")
        || message.contains("enabledBy")
        || message.contains("switched by")
    {
        "UI Layout (ui { })"
    } else if message.contains("at 44100 Hz")
        || message.contains("at 48000 Hz")
        || message.contains("at 22050 Hz")
        || message.contains("tapIn")
        || message.contains("nodes")
        || message.contains("delay memory")
    {
        "DSP Graph Compiler"
    } else {
        "Lua Script"
    }
}

/// Extracts a 1-based Lua line number from error strings like `plugin:14: ...` or `[string "plugin"]:14: ...`.
pub(crate) fn extract_error_line(message: &str) -> Option<usize> {
    for marker in ["plugin\"]:", "plugin]:", "plugin:"] {
        if let Some(pos) = message.find(marker) {
            let rest = &message[pos + marker.len()..];
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(line) = digits.parse::<usize>() {
                if line > 0 {
                    return Some(line);
                }
            }
        }
    }
    None
}

/// Runs deterministic multi-rate build checks, block-vs-frame bit-exactness, and a 10s CPU benchmark.
fn run_verification(slot_id: u64, source: &str, values: &[f32]) -> VerifyReport {
    let plugin = match Plugin::load(source) {
        Ok(p) => p,
        Err(err) => {
            return VerifyReport {
                slot_id,
                plugin_name: "Refused Script".to_string(),
                formats: Vec::new(),
                core_pct: 0.0,
                realtime_x: 0.0,
                platforms: Vec::new(),
                peak_db: -90.0,
                dc_offset: 0.0,
                non_finite: 0,
                block_exact: false,
                error: Some(err),
            };
        }
    };

    let matrix = [
        (22_050, 2),
        (44_100, 1),
        (44_100, 2),
        (48_000, 2),
        (96_000, 2),
    ];
    let formats: Vec<FormatCheck> = matrix
        .into_iter()
        .map(|(rate, ch)| FormatCheck {
            sample_rate: rate,
            channels: ch,
            result: plugin.build(rate, ch).map(|p| (p.len(), p.block())),
        })
        .collect();

    let program = match plugin.build(44_100, 2) {
        Ok(p) => p,
        Err(err) => {
            return VerifyReport {
                slot_id,
                plugin_name: plugin.info.name,
                formats,
                core_pct: 0.0,
                realtime_x: 0.0,
                platforms: Vec::new(),
                peak_db: -90.0,
                dc_offset: 0.0,
                non_finite: 0,
                block_exact: false,
                error: Some(err),
            };
        }
    };

    // Deterministic stereo noise (same LCG as examples/effectcost.rs) for 10 seconds at 44.1 kHz.
    let frames = 441_000usize;
    let mut seed = 0x1234_5678u32;
    let input: Vec<f32> = (0..frames * 2)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32 * 0.5 - 0.25
        })
        .collect();

    let mut bench_engine = Engine::new(program.clone());
    for (i, &v) in values.iter().enumerate() {
        bench_engine.set_parameter(i, v);
    }
    bench_engine.settle();

    let mut samples = input.clone();
    let started = Instant::now();
    bench_engine.run(&mut samples);
    let took = started.elapsed().as_secs_f64().max(1e-9);

    let mut peak = 0.0_f32;
    let mut sum = 0.0_f64;
    let mut non_finite = 0usize;
    for &s in &samples {
        if s.is_finite() {
            peak = peak.max(s.abs());
            sum += f64::from(s);
        } else {
            non_finite += 1;
        }
    }
    let dc_offset = (sum / samples.len().max(1) as f64) as f32;

    // 0.25s block-vs-frame bit-exactness verification.
    let check_len = (11_025 * 2).min(input.len());
    let mut by_frame = input[..check_len].to_vec();
    let mut by_block = input[..check_len].to_vec();
    let mut framed = Engine::new(program.clone());
    let mut blocked = Engine::new(program);
    for (i, &v) in values.iter().enumerate() {
        framed.set_parameter(i, v);
        blocked.set_parameter(i, v);
    }
    framed.settle();
    blocked.settle();
    for frame in by_frame.chunks_exact_mut(2) {
        framed.process(frame);
    }
    blocked.run(&mut by_block);
    let block_exact = by_frame
        .iter()
        .zip(&by_block)
        .all(|(a, b)| a.to_bits() == b.to_bits());

    let core_pct = took / 10.0 * 100.0;
    VerifyReport {
        slot_id,
        plugin_name: plugin.info.name,
        formats,
        core_pct,
        realtime_x: 10.0 / took,
        platforms: estimate_platforms(core_pct),
        peak_db: linear_to_db(peak),
        dc_offset,
        non_finite,
        block_exact,
        error: None,
    }
}

/// Produces rough, order-of-magnitude single-effect CPU estimates across target device classes
/// relative to the host's measured 44.1 kHz stereo benchmark (`core_pct`).
pub(crate) fn estimate_platforms(core_pct: f64) -> Vec<PlatformEstimate> {
    let base = core_pct.max(0.0);
    vec![
        PlatformEstimate {
            name: "Desktop",
            est_pct: base * 1.0,
            budget_pct: 25.0,
            note: "Apple Silicon / modern x86_64 (~1x this machine).\nSuggested single-effect budget: <25% so a multi-effect Rack and OS buffer stay glitch-free.",
        },
        PlatformEstimate {
            name: "iPad / Flagship",
            est_pct: base * 1.8,
            budget_pct: 20.0,
            note: "Ballpark for iPad (M/A-series) & flagship phones (~1.5-2.5x desktop).\nLeaves headroom for battery/thermal scaling and tight mobile callbacks; aim for <20%.",
        },
        PlatformEstimate {
            name: "WASM",
            est_pct: base * 3.0,
            budget_pct: 20.0,
            note: "Ballpark for browser WebAssembly AudioWorklet (~2.5-3.5x native desktop).\nRuns single-threaded on a strict 128-sample (2.9 ms) quantum; aim for <20%.",
        },
        PlatformEstimate {
            name: "Mid ARM",
            est_pct: base * 5.0,
            budget_pct: 25.0,
            note: "Ballpark for mid-range / older ARM phones & tablets on efficiency cores (~4-6x desktop).\nWide variance across SoCs -- aim for <25% (~5% on desktop) for safe everyday mobile playback.",
        },
    ]
}

/// Watches parent directories of loaded `.lua` files and debounces external modifications.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct FileWatcher {
    watcher: Option<RecommendedWatcher>,
    rx: Receiver<PathBuf>,
    watched_dirs: HashSet<PathBuf>,
    watched_files: HashSet<PathBuf>,
    pending: HashMap<PathBuf, Instant>,
    /// Ignore watcher events shortly after our own in-app Save writes to disk.
    ignore_until: HashMap<PathBuf, Instant>,
}

#[cfg(not(target_arch = "wasm32"))]
impl FileWatcher {
    pub(crate) fn new() -> Self {
        let (tx, rx) = mpsc::channel::<PathBuf>();
        let watcher = notify::recommended_watcher(move |event: Result<Event, notify::Error>| {
            let Ok(event) = event else {
                return;
            };
            let interesting = matches!(
                event.kind,
                EventKind::Modify(_) | EventKind::Create(_) | EventKind::Any
            );
            if !interesting {
                return;
            }
            for path in event.paths {
                if path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("lua"))
                {
                    let _ = tx.send(path);
                }
            }
        })
        .ok();

        Self {
            watcher,
            rx,
            watched_dirs: HashSet::new(),
            watched_files: HashSet::new(),
            pending: HashMap::new(),
            ignore_until: HashMap::new(),
        }
    }

    pub(crate) fn watch_file(&mut self, path: &Path) {
        let canonical = canonicalize_best_effort(path);
        self.watched_files.insert(canonical.clone());
        if let Some(parent) = canonical.parent() {
            if self.watched_dirs.insert(parent.to_path_buf()) {
                if let Some(watcher) = &mut self.watcher {
                    let _ = watcher.watch(parent, RecursiveMode::NonRecursive);
                }
            }
        }
    }

    /// Suppresses echo reload notifications for 400ms after the in-app editor saves `path`.
    pub(crate) fn mark_self_saved(&mut self, path: &Path) {
        let canonical = canonicalize_best_effort(path);
        self.ignore_until
            .insert(canonical, Instant::now() + Duration::from_millis(400));
    }

    /// Returns paths whose debounced modification window (80ms) has elapsed.
    pub(crate) fn poll_changed(&mut self) -> Vec<PathBuf> {
        let now = Instant::now();
        while let Ok(raw) = self.rx.try_recv() {
            let canonical = canonicalize_best_effort(&raw);
            if !self.watched_files.contains(&canonical) {
                continue;
            }
            if self
                .ignore_until
                .get(&canonical)
                .is_some_and(|until| now < *until)
            {
                continue;
            }
            self.pending.insert(canonical, now);
        }

        let debounce = Duration::from_millis(80);
        let ready: Vec<PathBuf> = self
            .pending
            .iter()
            .filter(|(_, when)| now.duration_since(**when) >= debounce)
            .map(|(path, _)| path.clone())
            .collect();
        for path in &ready {
            self.pending.remove(path);
        }
        ready
    }
}

/// No-op file watcher stub for browser WASM builds.
#[cfg(target_arch = "wasm32")]
pub(crate) struct FileWatcher;

#[cfg(target_arch = "wasm32")]
impl FileWatcher {
    pub(crate) fn new() -> Self {
        Self
    }

    #[allow(clippy::unused_self)]
    pub(crate) fn poll_changed(&mut self) -> Vec<PathBuf> {
        Vec::new()
    }
}

pub(crate) fn canonicalize_best_effort(path: &Path) -> PathBuf {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }
    #[cfg(target_arch = "wasm32")]
    {
        path.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_lua_error_line_numbers() {
        assert_eq!(
            extract_error_line("[string \"plugin\"]:14: unexpected symbol near '}'"),
            Some(14)
        );
        assert_eq!(extract_error_line("plugin:7: attempt to call nil"), Some(7));
        assert_eq!(
            extract_error_line("the plug-in has no plugin { } block"),
            None
        );
        // Verify against a real mlua syntax error on line 3.
        let err = Plugin::load("plugin { id = 't', name = 'T', version = '1' }\n\nlocal = ???")
            .unwrap_err();
        assert_eq!(extract_error_line(&err), Some(3), "raw error: {err}");
    }

    #[test]
    fn platform_budget_estimates_scale_monotonically() {
        let light = estimate_platforms(1.0);
        assert_eq!(light.len(), 4);
        assert!(light[0].est_pct < light[1].est_pct);
        assert!(light[1].est_pct < light[2].est_pct);
        assert!(light[2].est_pct < light[3].est_pct);
        assert!((light[0].est_pct - 1.0).abs() < 1e-6);
        assert!((light[3].est_pct - 5.0).abs() < 1e-6);
    }
}
