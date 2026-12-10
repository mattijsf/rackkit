// SPDX-License-Identifier: MPL-2.0

//! Main `rackkit-studio` application state, UI layout, hot-reload orchestration,
//! and real-time audio/telemetry integration.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use egui::{
    CentralPanel, Color32, ComboBox, Context, CornerRadius, Frame, Key, Modifiers, RichText,
    ScrollArea, SidePanel, Stroke, TopBottomPanel, Ui,
};
use web_time::Instant;

use crate::audio::{resolve_output_rate, AudioCommand, AudioOutput, AudioStartOptions};
use crate::editor::{draw_lua_editor, EditorState, LiveEditorContext, ScriptTemplate, TEMPLATES};
use crate::engine_bridge::Rack;
use crate::live_view::{CompiledProbe, LiveProbeRuntime};
use crate::loader::{
    canonicalize_best_effort, CompileStats, CompiledOutcome, FileWatcher, RefusalError,
    VerifyReport, Worker, WorkerJob, WorkerResult,
};
use crate::lua_fmt::format_lua;
use crate::music::MusicStyle;
use crate::sources::{ChannelMode, DecodedAudio, SourceKind, SourceParams};
use crate::state::PersistedState;
use crate::telemetry::TelemetryAnalyzer;
use crate::tracks::{format_duration, TrackLibrary};
use crate::visuals::{
    draw_analyzer_pane, draw_mini_stereo_meter, draw_stereo_meters, draw_stereo_meters_horizontal,
    AnalyzerOptions, AnalyzerView, ScopeOptions, SpectrogramCache,
};
use crate::widgets::{draw_plugin_controls, ControlAction};

/// Viewport dimensions below which `rackkit-studio` switches to its single-column compact/mobile layout.
const COMPACT_WIDTH_THRESHOLD: f32 = 820.0;
const COMPACT_HEIGHT_THRESHOLD: f32 = 520.0;

fn is_compact_layout(ctx: &Context) -> bool {
    let rect = ctx.screen_rect();
    rect.width() < COMPACT_WIDTH_THRESHOLD || rect.height() < COMPACT_HEIGHT_THRESHOLD
}

/// Active workspace tab when running in compact/mobile layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MobileTab {
    Rack,
    Controls,
    Code,
    Visuals,
    Source,
}

/// Center-pane view mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ViewMode {
    Split,
    Controls,
    Editor,
}

/// Discovered bundled `.lua` script for quick-loading from the sidebar.
#[derive(Debug, Clone)]
struct LibraryEntry {
    name: String,
    path: PathBuf,
    category: &'static str,
    bundled: Option<&'static str>,
}

/// One authored or loaded Lua effect slot tracked by the studio.
struct EffectSlot {
    slot_id: u64,
    title: String,
    path: Option<PathBuf>,
    editor_source: String,
    disk_source: String,
    last_valid_source: Option<String>,
    disk_conflict: bool,
    watch_disk: bool,
    rack_plugin_id: Option<String>,
    stats: Option<CompileStats>,
    compiled_probe: Option<CompiledProbe>,
    refusal: Option<RefusalError>,
    compiling: bool,
    latest_request_id: u64,
    pending_auto_compile: Option<Instant>,
    verify_report: Option<VerifyReport>,
    verifying: bool,
    auto_enable_on_first_load: bool,
}

impl EffectSlot {
    fn is_dirty(&self) -> bool {
        self.editor_source != self.disk_source
    }
}

/// Result from a non-blocking native OS file/folder dialog (avoids macOS `winit` re-entrancy).
#[cfg(not(target_arch = "wasm32"))]
enum DialogResult {
    LuaFiles(Vec<PathBuf>),
    LuaFolder(PathBuf),
    SaveLua {
        slot_id: u64,
        path: PathBuf,
    },
    AudioFiles {
        group: Option<String>,
        paths: Vec<PathBuf>,
    },
    AudioFolder(PathBuf),
    Cancelled,
}

/// Top-level `eframe::App` state for `rackkit-studio`.
pub struct StudioApp {
    rack: Rack,
    audio: Option<AudioOutput>,
    audio_error: Option<String>,
    selected_device: Option<String>,
    preferred_rate: Option<u32>,
    source_params: SourceParams,
    track_library: TrackLibrary,
    #[cfg(target_arch = "wasm32")]
    web_audio_bytes: HashMap<PathBuf, Vec<u8>>,
    creating_track_group: bool,
    new_group_name: String,
    renaming_group: Option<(String, String)>,
    sidebar_loaded_height: f32,
    sidebar_tracks_height: f32,
    split_controls_fraction: f32,
    analyzer_split_fraction: f32,
    decoded_audio: Option<DecodedAudio>,
    scrub_preview_frame: Option<usize>,
    decoding_audio: bool,
    decoding_path: Option<PathBuf>,
    decode_auto_play: bool,
    audio_file_error: Option<String>,
    bypass: bool,
    master_db: f32,
    safety_limiter: bool,

    telemetry: TelemetryAnalyzer,
    scope_opts: ScopeOptions,
    analyzer_opts: AnalyzerOptions,
    left_analyzer: AnalyzerView,
    right_analyzer: AnalyzerView,
    spectro_cache: SpectrogramCache,

    worker: Worker,
    watcher: FileWatcher,
    #[cfg(not(target_arch = "wasm32"))]
    dialog_tx: Sender<DialogResult>,
    #[cfg(not(target_arch = "wasm32"))]
    dialog_rx: Receiver<DialogResult>,
    #[cfg(not(target_arch = "wasm32"))]
    dialog_open: bool,
    slots: Vec<EffectSlot>,
    pending_rack_entries: HashMap<String, String>,
    selected_slot: Option<usize>,
    dragging_slot: Option<usize>,
    next_slot_id: u64,
    next_request_id: u64,
    auto_compile: bool,
    format_on_save: bool,
    view_mode: ViewMode,
    mobile_tab: MobileTab,
    mobile_dual_analyzers: bool,
    compact_layout: bool,
    editor_state: EditorState,
    live_probe: LiveProbeRuntime,
    library: Vec<LibraryEntry>,
    status_toast: Option<(String, Instant)>,
    impulse_animate_until: Option<Instant>,
    /// True on virtualized / software GL renderers (e.g. `VMware` SVGA3D, llvmpipe) to cap repaint rate to ~30 fps.
    software_gl: bool,
}

impl StudioApp {
    /// Creates a new `rackkit-studio` instance, restoring persisted session state when available.
    pub fn new(cli_paths: &[PathBuf], storage: Option<&dyn eframe::Storage>) -> Self {
        let persisted = PersistedState::load_from_storage(storage);
        let init = persisted.clone().unwrap_or_default();
        let source_params = SourceParams {
            kind: init.source_kind,
            music_style: init.music_style,
            freq_hz: init.freq_hz,
            level_db: init.level_db,
            sweep_seconds: init.sweep_seconds,
            impulse_seconds: init.impulse_seconds,
            channel_mode: init.channel_mode,
            playing: false, // Never auto-play unexpectedly on launch.
            loop_file: init.loop_file,
        };
        let mut editor_state = EditorState::default();
        editor_state.show_api_ref = init.show_api_ref;
        editor_state.show_live_view = init.show_live_view;
        #[cfg(target_arch = "wasm32")]
        let view_mode = if persisted.is_none() && web_picker::rackkit_is_mobile() {
            // Avoid running shadow live-probe DSP on mobile main thread by default.
            editor_state.show_live_view = false;
            ViewMode::Controls
        } else {
            init.view_mode
        };
        #[cfg(not(target_arch = "wasm32"))]
        let view_mode = init.view_mode;

        #[cfg(not(target_arch = "wasm32"))]
        let (dialog_tx, dialog_rx) = mpsc::channel();
        let mut app = Self {
            rack: Rack::default(),
            audio: None,
            audio_error: None,
            selected_device: init.selected_device,
            preferred_rate: init.preferred_rate,
            source_params,
            track_library: TrackLibrary::load_default(),
            #[cfg(target_arch = "wasm32")]
            web_audio_bytes: HashMap::new(),
            creating_track_group: false,
            new_group_name: String::new(),
            renaming_group: None,
            sidebar_loaded_height: init.sidebar_loaded_height,
            sidebar_tracks_height: init.sidebar_tracks_height,
            split_controls_fraction: init.split_controls_fraction,
            analyzer_split_fraction: init.analyzer_split_fraction,
            decoded_audio: None,
            scrub_preview_frame: None,
            decoding_audio: false,
            decoding_path: None,
            decode_auto_play: false,
            audio_file_error: None,
            bypass: init.bypass,
            master_db: init.master_db,
            safety_limiter: init.safety_limiter,
            telemetry: TelemetryAnalyzer::new(),
            scope_opts: init.scope_opts,
            analyzer_opts: init.analyzer_opts,
            left_analyzer: init.left_analyzer,
            right_analyzer: init.right_analyzer,
            spectro_cache: SpectrogramCache::default(),
            worker: Worker::spawn(),
            watcher: FileWatcher::new(),
            #[cfg(not(target_arch = "wasm32"))]
            dialog_tx,
            #[cfg(not(target_arch = "wasm32"))]
            dialog_rx,
            #[cfg(not(target_arch = "wasm32"))]
            dialog_open: false,
            slots: Vec::new(),
            pending_rack_entries: HashMap::new(),
            selected_slot: None,
            dragging_slot: None,
            next_slot_id: 1,
            next_request_id: 1,
            auto_compile: init.auto_compile,
            format_on_save: init.format_on_save,
            view_mode,
            mobile_tab: MobileTab::Controls,
            mobile_dual_analyzers: false,
            compact_layout: false,
            editor_state,
            live_probe: LiveProbeRuntime::empty(),
            library: discover_library(),
            status_toast: None,
            impulse_animate_until: None,
            software_gl: detect_virtual_or_software_gpu(),
        };

        app.reconnect_audio();
        app.restore_session(cli_paths, persisted.as_ref());
        app
    }

    /// Marks the active renderer as virtual/software so animations cap to ~30 fps.
    #[cfg(target_os = "windows")]
    pub fn set_software_gl(&mut self, software: bool) {
        self.software_gl = software;
    }

    fn restore_session(&mut self, cli_paths: &[PathBuf], persisted: Option<&PersistedState>) {
        if self.source_params.kind == SourceKind::AudioFile {
            if let Some(path) = self.track_library.preferred_existing_path() {
                self.load_saved_track(&path, false);
            }
        }

        if !cli_paths.is_empty() {
            for path in cli_paths {
                self.open_path(path, true);
            }
            return;
        }

        if let Some(state) = persisted {
            #[cfg(not(target_arch = "wasm32"))]
            let existing: Vec<PathBuf> = state
                .loaded_paths
                .iter()
                .filter(|p| p.is_file())
                .cloned()
                .collect();
            #[cfg(target_arch = "wasm32")]
            let existing: Vec<PathBuf> = state
                .loaded_paths
                .iter()
                .filter(|p| self.library.iter().any(|e| &e.path == *p))
                .cloned()
                .collect();
            if !existing.is_empty() {
                self.pending_rack_entries = PersistedState::parse_rack_entries(&state.rack_state);
                for path in &existing {
                    self.open_library_or_disk_path(path, false);
                }
                if let Some(sel) = state.selected_slot {
                    if sel < self.slots.len() {
                        self.selected_slot = Some(sel);
                    }
                }
                return;
            }
        }

        // First launch (or no saved scripts exist): load one bundled effect ready to audition.
        if let Some(entry) = self
            .library
            .iter()
            .find(|e| e.name == "bass_treble.lua")
            .or_else(|| self.library.first())
            .cloned()
        {
            self.open_library_entry(&entry, true);
        } else {
            self.create_from_template(TEMPLATES[0], true);
        }
    }

    fn snapshot_persisted_state(&self) -> PersistedState {
        let loaded_paths = self.slots.iter().filter_map(|s| s.path.clone()).collect();
        PersistedState {
            sidebar_loaded_height: self.sidebar_loaded_height,
            sidebar_tracks_height: self.sidebar_tracks_height,
            split_controls_fraction: self.split_controls_fraction,
            analyzer_split_fraction: self.analyzer_split_fraction,
            view_mode: self.view_mode,
            auto_compile: self.auto_compile,
            format_on_save: self.format_on_save,
            show_api_ref: self.editor_state.show_api_ref,
            show_live_view: self.editor_state.show_live_view,
            left_analyzer: self.left_analyzer,
            right_analyzer: self.right_analyzer,
            analyzer_opts: self.analyzer_opts,
            scope_opts: self.scope_opts,
            selected_device: self.selected_device.clone(),
            preferred_rate: self.preferred_rate,
            bypass: self.bypass,
            master_db: self.master_db,
            safety_limiter: self.safety_limiter,
            source_kind: self.source_params.kind,
            music_style: self.source_params.music_style,
            level_db: self.source_params.level_db,
            freq_hz: self.source_params.freq_hz,
            sweep_seconds: self.source_params.sweep_seconds,
            impulse_seconds: self.source_params.impulse_seconds,
            channel_mode: self.source_params.channel_mode,
            loop_file: self.source_params.loop_file,
            loaded_paths,
            selected_slot: self.selected_slot,
            rack_state: self.rack.state(),
        }
    }

    fn active_sample_rate(&self) -> u32 {
        self.audio.as_ref().map_or(44_100, |a| a.info.sample_rate)
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.status_toast = Some((msg.into(), Instant::now()));
    }

    fn reconnect_audio(&mut self) {
        self.audio = None;
        self.audio_error = None;
        let resolved = resolve_output_rate(self.selected_device.as_deref(), self.preferred_rate);
        match resolved {
            Ok((handle, info)) => {
                let rate = info.sample_rate;
                let voice = self.rack.connect(rate);
                let initial_file = self.decoded_audio.as_ref().map(|d| d.samples.clone());
                match AudioOutput::start(
                    handle,
                    info,
                    voice,
                    AudioStartOptions {
                        source: self.source_params.clone(),
                        file: initial_file,
                        bypass: self.bypass,
                        master_db: self.master_db,
                        safety_limiter: self.safety_limiter,
                    },
                ) {
                    Ok(output) => {
                        let new_rate = output.info.sample_rate;
                        self.selected_device = Some(output.info.device_name.clone());
                        self.preferred_rate = Some(new_rate);
                        self.audio = Some(output);
                        // Re-resample loaded audio file if active sample rate changed.
                        if let Some(decoded) = &self.decoded_audio {
                            if decoded.target_sample_rate != new_rate {
                                let path = decoded.path.clone();
                                self.start_decode_audio(path, false);
                            }
                        }
                        // Refresh compile stats for loaded slots at the new sample rate.
                        for i in 0..self.slots.len() {
                            self.dispatch_compile(i, false);
                        }
                    }
                    Err(err) => self.audio_error = Some(err),
                }
            }
            Err(err) => self.audio_error = Some(err),
        }
    }

    fn send_audio(&mut self, cmd: AudioCommand) {
        if let Some(audio) = &mut self.audio {
            audio.send(cmd);
        }
    }

    fn sync_source_params(&mut self) {
        self.send_audio(AudioCommand::SetSource(self.source_params.clone()));
    }

    fn open_path(&mut self, path: &Path, auto_enable: bool) {
        #[cfg(not(target_arch = "wasm32"))]
        if path.is_dir() {
            let mut lua_files = Vec::new();
            let mut audio_files = Vec::new();
            for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
                let p = entry.path();
                if !p.is_file() {
                    continue;
                }
                let ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if ext == "lua" {
                    lua_files.push(p);
                } else if is_supported_audio_ext(&ext) {
                    audio_files.push(p);
                }
            }
            lua_files.sort();
            audio_files.sort();
            for (idx, file) in lua_files.into_iter().enumerate() {
                self.open_lua_file(&file, auto_enable && idx == 0);
            }
            if !audio_files.is_empty() {
                let group_name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .filter(|s| !s.trim().is_empty());
                self.add_audio_tracks(&audio_files, group_name.as_deref(), true);
            }
            return;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext == "lua" {
            self.open_library_or_disk_path(path, auto_enable);
        } else if is_supported_audio_ext(&ext) {
            self.load_saved_track(path, true);
        } else {
            self.set_toast(format!("Unsupported file type: {}", path.display()));
        }
    }

    fn open_library_or_disk_path(&mut self, path: &Path, auto_enable: bool) {
        if let Some(entry) = self.library.iter().find(|e| e.path == path).cloned() {
            self.open_library_entry(&entry, auto_enable);
        } else {
            self.open_lua_file(path, auto_enable);
        }
    }

    fn open_library_entry(&mut self, entry: &LibraryEntry, auto_enable: bool) {
        if let Some(source) = entry.bundled {
            self.open_lua_source(
                entry.name.clone(),
                Some(entry.path.clone()),
                source.to_string(),
                auto_enable,
            );
        } else {
            self.open_lua_file(&entry.path, auto_enable);
        }
    }

    fn open_lua_source(
        &mut self,
        title: String,
        virtual_path: Option<PathBuf>,
        source: String,
        auto_enable: bool,
    ) {
        if let Some(ref vp) = virtual_path {
            if let Some(existing) = self
                .slots
                .iter()
                .position(|s| s.path.as_deref() == Some(vp.as_path()))
            {
                self.selected_slot = Some(existing);
                return;
            }
        }
        let slot_id = self.next_slot_id;
        self.next_slot_id += 1;
        let idx = self.slots.len();
        self.slots.push(EffectSlot {
            slot_id,
            title,
            path: virtual_path,
            editor_source: source.clone(),
            disk_source: source,
            last_valid_source: None,
            disk_conflict: false,
            watch_disk: false,
            rack_plugin_id: None,
            stats: None,
            compiled_probe: None,
            refusal: None,
            compiling: false,
            latest_request_id: 0,
            pending_auto_compile: None,
            verify_report: None,
            verifying: false,
            auto_enable_on_first_load: auto_enable,
        });
        self.selected_slot = Some(idx);
        self.dispatch_compile(idx, false);
    }

    fn open_lua_file(&mut self, path: &Path, auto_enable: bool) {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (path, auto_enable);
            self.set_toast("Drop a .lua file onto the browser window to open it");
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let canonical = canonicalize_best_effort(path);
            // Select existing slot if this file is already open.
            if let Some(existing) = self
                .slots
                .iter()
                .position(|s| s.path.as_deref() == Some(canonical.as_path()))
            {
                self.selected_slot = Some(existing);
                self.reload_slot_from_disk(existing);
                return;
            }
            let source = match std::fs::read_to_string(&canonical) {
                Ok(text) => text,
                Err(err) => {
                    self.set_toast(format!("Could not read {}: {err}", path.display()));
                    return;
                }
            };
            let title = canonical.file_name().map_or_else(
                || "script.lua".to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            self.watcher.watch_file(&canonical);

            let slot_id = self.next_slot_id;
            self.next_slot_id += 1;
            let idx = self.slots.len();
            self.slots.push(EffectSlot {
                slot_id,
                title,
                path: Some(canonical),
                editor_source: source.clone(),
                disk_source: source,
                last_valid_source: None,
                disk_conflict: false,
                watch_disk: true,
                rack_plugin_id: None,
                stats: None,
                compiled_probe: None,
                refusal: None,
                compiling: false,
                latest_request_id: 0,
                pending_auto_compile: None,
                verify_report: None,
                verifying: false,
                auto_enable_on_first_load: auto_enable,
            });
            self.selected_slot = Some(idx);
            self.dispatch_compile(idx, true);
        }
    }

    fn create_from_template(&mut self, template: ScriptTemplate, auto_enable: bool) {
        let slot_id = self.next_slot_id;
        self.next_slot_id += 1;
        // Make plugin id unique if creating multiple scratch scripts.
        let source = if slot_id > 1 {
            template
                .source
                .replace("example.studio.", &format!("example.studio.s{slot_id}."))
        } else {
            template.source.to_string()
        };
        let idx = self.slots.len();
        self.slots.push(EffectSlot {
            slot_id,
            title: format!("{} (unsaved)", template.name),
            path: None,
            editor_source: source.clone(),
            disk_source: source,
            last_valid_source: None,
            disk_conflict: false,
            watch_disk: true,
            rack_plugin_id: None,
            stats: None,
            compiled_probe: None,
            refusal: None,
            compiling: false,
            latest_request_id: 0,
            pending_auto_compile: None,
            verify_report: None,
            verifying: false,
            auto_enable_on_first_load: auto_enable,
        });
        self.selected_slot = Some(idx);
        self.dispatch_compile(idx, false);
    }

    fn dispatch_compile(&mut self, slot_idx: usize, from_disk: bool) {
        let sample_rate = self.active_sample_rate();
        let request_id = self.next_request_id;
        self.next_request_id += 1;
        let Some(slot) = self.slots.get_mut(slot_idx) else {
            return;
        };
        slot.compiling = true;
        slot.latest_request_id = request_id;
        slot.pending_auto_compile = None;
        self.worker.send(WorkerJob::Compile {
            request_id,
            slot_id: slot.slot_id,
            source: slot.editor_source.clone(),
            sample_rate,
            from_disk,
        });
    }

    fn reload_slot_from_disk(&mut self, slot_idx: usize) {
        #[cfg(target_arch = "wasm32")]
        {
            if let Some(slot) = self.slots.get_mut(slot_idx) {
                slot.editor_source = slot.disk_source.clone();
                slot.disk_conflict = false;
            }
            self.dispatch_compile(slot_idx, false);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(path) = self.slots.get(slot_idx).and_then(|s| s.path.clone()) else {
                return;
            };
            match std::fs::read_to_string(&path) {
                Ok(text) => {
                    if let Some(slot) = self.slots.get_mut(slot_idx) {
                        slot.editor_source.clone_from(&text);
                        slot.disk_source = text;
                        slot.disk_conflict = false;
                    }
                    self.dispatch_compile(slot_idx, true);
                }
                Err(err) => self.set_toast(format!("Reload failed: {err}")),
            }
        }
    }

    fn format_slot(&mut self, slot_idx: usize) -> bool {
        let Some(slot) = self.slots.get_mut(slot_idx) else {
            return false;
        };
        let formatted = format_lua(&slot.editor_source);
        if formatted == slot.editor_source {
            return false;
        }
        slot.editor_source = formatted;
        true
    }

    fn save_slot(&mut self, slot_idx: usize, force_dialog: bool) {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = force_dialog;
            let formatted_now = if self.format_on_save {
                self.format_slot(slot_idx)
            } else {
                false
            };
            let Some(slot) = self.slots.get_mut(slot_idx) else {
                return;
            };
            let filename = slot
                .path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| {
                    let stem: String = slot
                        .title
                        .chars()
                        .map(|c| {
                            if c.is_ascii_alphanumeric() {
                                c.to_ascii_lowercase()
                            } else {
                                '_'
                            }
                        })
                        .collect();
                    format!("{}.lua", stem.trim_matches('_'))
                });
            let source = slot.editor_source.clone();
            slot.disk_source.clone_from(&source);
            slot.disk_conflict = false;
            trigger_browser_download(&filename, &source);
            self.dispatch_compile(slot_idx, false);
            if formatted_now {
                self.set_toast(format!("Formatted & downloaded {filename}"));
            } else {
                self.set_toast(format!("Downloaded {filename}"));
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let target_path = if force_dialog {
                None
            } else {
                self.slots.get(slot_idx).and_then(|s| s.path.clone())
            };
            if let Some(path) = target_path {
                self.write_slot_to_path(slot_idx, &path);
                return;
            }
            let Some(slot_id) = self.slots.get(slot_idx).map(|s| s.slot_id) else {
                return;
            };
            self.spawn_dialog(move || {
                rfd::FileDialog::new()
                    .add_filter("Lua DSP Effect", &["lua"])
                    .set_file_name("effect.lua")
                    .save_file()
                    .map_or(DialogResult::Cancelled, |chosen| DialogResult::SaveLua {
                        slot_id,
                        path: canonicalize_best_effort(&chosen),
                    })
            });
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn write_slot_to_path(&mut self, slot_idx: usize, path: &Path) {
        let formatted_now = if self.format_on_save {
            self.format_slot(slot_idx)
        } else {
            false
        };
        let Some(source) = self.slots.get(slot_idx).map(|s| s.editor_source.clone()) else {
            return;
        };
        self.watcher.mark_self_saved(path);
        match std::fs::write(path, &source) {
            Ok(()) => {
                self.watcher.watch_file(path);
                if let Some(slot) = self.slots.get_mut(slot_idx) {
                    slot.path = Some(path.to_path_buf());
                    slot.disk_source = source;
                    slot.disk_conflict = false;
                    if slot.rack_plugin_id.is_none() {
                        if let Some(name) = path.file_name() {
                            slot.title = name.to_string_lossy().into_owned();
                        }
                    }
                }
                self.dispatch_compile(slot_idx, false);
                if formatted_now {
                    self.set_toast(format!("Formatted & saved {}", path.display()));
                } else {
                    self.set_toast(format!("Saved {}", path.display()));
                }
            }
            Err(err) => self.set_toast(format!("Save failed: {err}")),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn spawn_dialog(&mut self, job: impl FnOnce() -> DialogResult + Send + 'static) {
        if self.dialog_open {
            return;
        }
        self.dialog_open = true;
        let tx = self.dialog_tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(job());
        });
    }

    fn remove_slot(&mut self, slot_idx: usize) {
        if slot_idx >= self.slots.len() {
            return;
        }
        self.dragging_slot = None;
        let removed = self.slots.remove(slot_idx);
        if let Some(id) = removed.rack_plugin_id {
            if let Some(rack_idx) = self.rack_index_by_id(&id) {
                self.rack.remove(rack_idx);
            }
        }
        if self.slots.is_empty() {
            self.selected_slot = None;
        } else if let Some(sel) = self.selected_slot {
            if sel >= self.slots.len() {
                self.selected_slot = Some(self.slots.len() - 1);
            }
        }
    }

    fn reorder_slot(&mut self, from_idx: usize, to_idx: usize) {
        if from_idx == to_idx || from_idx >= self.slots.len() || to_idx >= self.slots.len() {
            return;
        }
        let moved = self.slots.remove(from_idx);
        let title = moved.title.clone();
        self.slots.insert(to_idx, moved);
        if let Some(sel) = self.selected_slot {
            self.selected_slot = Some(remap_index_after_move(sel, from_idx, to_idx));
        }
        self.sync_rack_order();
        self.set_toast(format!("Moved {title} to slot #{}", to_idx + 1));
    }

    /// Rebuilds the live `Rack` chain to match `self.slots` order while preserving every
    /// effect's ON/OFF switch and parameter values (no changes needed to core `Rack`).
    fn sync_rack_order(&mut self) {
        let saved_state = self.rack.state();
        while !self.rack.effects().is_empty() {
            self.rack.remove(0);
        }
        for slot in &self.slots {
            if let Some(src) = &slot.last_valid_source {
                let _ = self.rack.add(src);
            }
        }
        self.rack.restore(&saved_state);
    }

    fn start_verify(&mut self, slot_idx: usize) {
        let Some(slot) = self.slots.get_mut(slot_idx) else {
            return;
        };
        let slot_id = slot.slot_id;
        let source = slot.editor_source.clone();
        let rack_id = slot.rack_plugin_id.clone();
        slot.verifying = true;
        let values = rack_id
            .as_deref()
            .and_then(|id| self.rack_index_by_id(id))
            .map_or_else(Vec::new, |idx| self.rack.effects()[idx].values.clone());
        self.worker.send(WorkerJob::Verify {
            slot_id,
            source,
            values,
        });
    }

    fn start_decode_audio(&mut self, path: PathBuf, auto_play: bool) {
        #[cfg(target_arch = "wasm32")]
        {
            let Some(bytes) = self.web_audio_bytes.get(&path).cloned() else {
                self.audio_file_error =
                    Some("Audio bytes not in browser memory; drop the file again".into());
                return;
            };
            let name = path
                .file_name()
                .map_or_else(|| "audio".to_string(), |n| n.to_string_lossy().into_owned());
            let path_key = path.to_string_lossy().into_owned();
            self.decoding_audio = true;
            self.decoding_path = Some(path);
            self.decode_auto_play = auto_play;
            self.audio_file_error = None;
            web_picker::rackkit_decode_audio(&path_key, &name, &bytes, self.active_sample_rate());
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.decoding_audio = true;
            self.decoding_path = Some(path.clone());
            self.decode_auto_play = auto_play;
            self.audio_file_error = None;
            self.worker.send(WorkerJob::DecodeAudio {
                path,
                target_sample_rate: self.active_sample_rate(),
            });
        }
    }

    fn load_saved_track(&mut self, path: &Path, auto_play: bool) {
        let canonical = canonicalize_best_effort(path);
        #[cfg(not(target_arch = "wasm32"))]
        if !canonical.is_file() {
            self.track_library.mark_missing(&canonical);
            self.audio_file_error = Some(format!("File no longer exists: {}", canonical.display()));
            self.set_toast("Track file no longer exists on disk");
            return;
        }
        self.track_library
            .upsert(&canonical, None, None, None, true);
        self.start_decode_audio(canonical, auto_play);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn add_audio_tracks(&mut self, paths: &[PathBuf], group: Option<&str>, auto_play: bool) {
        let mut first_existing: Option<PathBuf> = None;
        let mut added_count = 0usize;
        // Iterate in reverse so inserting at index 0 preserves the user's file order.
        for path in paths.iter().rev() {
            let canonical = canonicalize_best_effort(path);
            let exists = canonical.is_file();
            self.track_library
                .upsert(&canonical, group, None, None, false);
            if exists {
                first_existing = Some(canonical);
                added_count += 1;
            }
        }
        if let Some(first) = first_existing {
            self.track_library.upsert(&first, group, None, None, true);
            if added_count > 1 {
                if let Some(g) = group {
                    self.set_toast(format!("Added {added_count} tracks to \"{g}\""));
                } else {
                    self.set_toast(format!("Added {added_count} audio tracks"));
                }
            }
            self.start_decode_audio(first, auto_play);
        } else if !paths.is_empty() {
            self.audio_file_error = Some("Selected audio file(s) no longer exist on disk".into());
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn import_audio_folder(&mut self, dir: &Path) {
        let mut audio_files: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| is_supported_audio_ext(&e.to_ascii_lowercase()))
            })
            .collect();
        audio_files.sort();
        if audio_files.is_empty() {
            self.set_toast(format!("No supported audio files in {}", dir.display()));
            return;
        }
        let group_name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.trim().is_empty());
        self.add_audio_tracks(&audio_files, group_name.as_deref(), true);
    }

    fn delete_track_group(&mut self, group: &str) {
        let removed = self.track_library.remove_group_and_tracks(group);
        let unloaded = self
            .decoded_audio
            .as_ref()
            .is_some_and(|loaded| removed.iter().any(|r| r.path == loaded.path))
            || self
                .decoding_path
                .as_deref()
                .is_some_and(|decoding| removed.iter().any(|r| r.path.as_path() == decoding));
        if unloaded {
            self.unload_current_audio();
        }
        let n = removed.len();
        let plural = if n == 1 { "" } else { "s" };
        self.set_toast(format!("Removed group \"{group}\" ({n} track{plural})"));
    }

    fn unload_current_audio(&mut self) {
        self.decoded_audio = None;
        self.scrub_preview_frame = None;
        self.decoding_audio = false;
        self.decoding_path = None;
        self.audio_file_error = None;
        self.send_audio(AudioCommand::SetFile(None));
    }

    fn remove_saved_track(&mut self, idx: usize) {
        if let Some(removed) = self.track_library.remove_at(idx) {
            let matches_loaded = self
                .decoded_audio
                .as_ref()
                .is_some_and(|d| d.path == removed.path);
            let matches_decoding = self.decoding_path.as_deref() == Some(removed.path.as_path());
            if matches_loaded || matches_decoding {
                self.unload_current_audio();
            }
            self.set_toast(format!("Removed {}", removed.name));
        }
    }

    fn cleanup_missing_tracks(&mut self) {
        let removed = self.track_library.cleanup_missing();
        if let Some(loaded) = &self.decoded_audio {
            if !loaded.path.is_file() {
                self.unload_current_audio();
            }
        }
        if removed > 0 {
            let plural = if removed == 1 { "" } else { "s" };
            self.set_toast(format!("Removed {removed} missing track{plural}"));
        } else {
            self.set_toast("All saved tracks exist on disk");
        }
    }

    fn clear_all_tracks(&mut self) {
        let had_groups = !self.track_library.groups().is_empty();
        let removed = self.track_library.clear_all();
        self.unload_current_audio();
        self.creating_track_group = false;
        self.renaming_group = None;
        if removed > 0 {
            let plural = if removed == 1 { "" } else { "s" };
            self.set_toast(format!("Cleared {removed} saved audio track{plural}"));
        } else if had_groups {
            self.set_toast("Cleared saved audio groups");
        } else {
            self.set_toast("Audio track library is already empty");
        }
    }

    fn rack_index_by_id(&self, id: &str) -> Option<usize> {
        self.rack
            .effects()
            .iter()
            .position(|e| e.plugin.info.id == id)
    }

    fn poll_dialogs(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        while let Ok(res) = self.dialog_rx.try_recv() {
            self.dialog_open = false;
            match res {
                DialogResult::LuaFiles(files) => {
                    for (idx, file) in files.into_iter().enumerate() {
                        self.open_lua_file(&file, idx == 0);
                    }
                }
                DialogResult::LuaFolder(dir) => self.open_path(&dir, false),
                DialogResult::SaveLua { slot_id, path } => {
                    if let Some(idx) = self.slots.iter().position(|s| s.slot_id == slot_id) {
                        self.write_slot_to_path(idx, &path);
                    }
                }
                DialogResult::AudioFiles { group, paths } => {
                    self.add_audio_tracks(&paths, group.as_deref(), true);
                }
                DialogResult::AudioFolder(dir) => self.import_audio_folder(&dir),
                DialogResult::Cancelled => {}
            }
        }
        #[cfg(target_arch = "wasm32")]
        self.poll_web_picked_files();
    }

    #[cfg(target_arch = "wasm32")]
    fn poll_web_picked_files(&mut self) {
        let mut first_audio_to_play: Option<PathBuf> = None;
        loop {
            let meta_json = web_picker::rackkit_take_picked_meta();
            if meta_json.is_empty() {
                break;
            }
            let bytes = web_picker::rackkit_take_picked_bytes();
            let Ok(meta) = serde_json::from_str::<serde_json::Value>(&meta_json) else {
                continue;
            };
            let kind = meta.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            let name = meta
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("file")
                .to_string();
            let group_raw = meta.get("group").and_then(|v| v.as_str()).unwrap_or("");
            let folder_raw = meta.get("folder").and_then(|v| v.as_str()).unwrap_or("");
            let auto_play = meta
                .get("autoPlay")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);

            let path = PathBuf::from(&name);
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();

            match kind {
                "lua" => {
                    if ext == "lua" {
                        match String::from_utf8(bytes) {
                            Ok(src) => self.open_lua_source(name, Some(path), src, auto_play),
                            Err(_) => self.set_toast(format!("Could not decode UTF-8 in {name}")),
                        }
                    }
                }
                "audio" | "audio_folder" => {
                    if !is_supported_audio_ext(&ext) {
                        continue;
                    }
                    let group = if !group_raw.is_empty() {
                        Some(group_raw)
                    } else if !folder_raw.is_empty() {
                        Some(folder_raw)
                    } else {
                        None
                    };
                    let track_path = if let Some(g) = group {
                        PathBuf::from(g).join(&name)
                    } else {
                        path
                    };
                    self.web_audio_bytes.insert(track_path.clone(), bytes);
                    let is_first = first_audio_to_play.is_none();
                    self.track_library
                        .upsert(&track_path, group, None, None, is_first);
                    if is_first {
                        first_audio_to_play = Some(track_path);
                    }
                }
                _ => {}
            }
        }
        if let Some(track_path) = first_audio_to_play {
            if let Some(audio) = &self.audio {
                audio.resume_if_suspended();
            }
            self.start_decode_audio(track_path, true);
        }

        // Drain completed off-main-thread Web Audio decodeAudioData results.
        loop {
            let meta_json = web_picker::rackkit_take_decoded_meta();
            if meta_json.is_empty() {
                break;
            }
            let pcm = web_picker::rackkit_take_decoded_pcm();
            let Ok(meta) = serde_json::from_str::<serde_json::Value>(&meta_json) else {
                continue;
            };
            let path_key = meta.get("pathKey").and_then(|v| v.as_str()).unwrap_or("");
            let path = PathBuf::from(path_key);
            let ok = meta
                .get("ok")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            if ok {
                let name = meta
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("audio")
                    .to_string();
                let source_sample_rate = meta
                    .get("sampleRate")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(48_000) as u32;
                let target_sample_rate =
                    meta.get("targetSampleRate")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(u64::from(source_sample_rate)) as u32;
                let decoded = DecodedAudio {
                    name,
                    path: path.clone(),
                    source_sample_rate,
                    target_sample_rate,
                    samples: std::sync::Arc::new(pcm),
                };
                self.handle_audio_decoded(&path, Ok(decoded));
            } else {
                let err = meta
                    .get("err")
                    .and_then(|v| v.as_str())
                    .unwrap_or("audio decode failed")
                    .to_string();
                self.handle_audio_decoded(&path, Err(err));
            }
        }
    }

    fn poll_background(&mut self) {
        // 0. Consume results from non-blocking OS file/folder dialogs.
        self.poll_dialogs();

        // 1. Drain retired Rack chains and audio file buffers.
        self.rack.collect();
        if let Some(audio) = &mut self.audio {
            audio.reclaim_retired();
            let sr = audio.info.sample_rate;
            self.telemetry.drain(&mut audio.telemetry, sr);
            if self.telemetry.file_finished {
                self.telemetry.file_finished = false;
                if self.source_params.kind == SourceKind::AudioFile && !self.source_params.loop_file
                {
                    self.source_params.playing = false;
                    self.sync_source_params();
                }
            }
        }

        // 2. Poll debounced external file edits from notify.
        for changed_path in self.watcher.poll_changed() {
            let matching: Vec<usize> = self
                .slots
                .iter()
                .enumerate()
                .filter_map(|(idx, slot)| {
                    (slot.watch_disk && slot.path.as_deref() == Some(changed_path.as_path()))
                        .then_some(idx)
                })
                .collect();
            for idx in matching {
                if self.slots[idx].is_dirty() {
                    self.slots[idx].disk_conflict = true;
                } else {
                    self.reload_slot_from_disk(idx);
                }
            }
        }

        // 3. Fire debounced in-app auto-compiles (paused while autocomplete popup is open).
        if self.auto_compile && !self.editor_state.is_autocomplete_open() {
            let now = Instant::now();
            let due: Vec<usize> = self
                .slots
                .iter()
                .enumerate()
                .filter_map(|(i, s)| {
                    s.pending_auto_compile
                        .is_some_and(|when| now >= when)
                        .then_some(i)
                })
                .collect();
            for idx in due {
                self.dispatch_compile(idx, false);
            }
        }

        // 4. Consume completed worker results.
        for result in self.worker.poll() {
            match result {
                WorkerResult::Compiled {
                    request_id,
                    slot_id,
                    source,
                    from_disk,
                    outcome,
                } => self.handle_compiled(request_id, slot_id, &source, from_disk, outcome),
                WorkerResult::Verified(report) => {
                    if let Some(slot) = self.slots.iter_mut().find(|s| s.slot_id == report.slot_id)
                    {
                        slot.verifying = false;
                        slot.verify_report = Some(report);
                    }
                }
                #[cfg(not(target_arch = "wasm32"))]
                WorkerResult::AudioDecoded { path, outcome } => {
                    self.handle_audio_decoded(&path, outcome);
                }
            }
        }
        // 5. Step Strudel-style shadow live view probes on newly arrived dry audio.
        self.update_live_probe();
    }

    fn handle_audio_decoded(&mut self, path: &Path, outcome: Result<DecodedAudio, String>) {
        if self.decoding_path.as_deref() != Some(path) {
            return;
        }
        self.decoding_audio = false;
        self.decoding_path = None;
        match outcome {
            Ok(decoded) => {
                let samples = decoded.samples.clone();
                let dur = decoded.duration_secs();
                let src_rate = decoded.source_sample_rate;
                self.track_library
                    .upsert(&decoded.path, None, Some(dur), Some(src_rate), true);
                self.set_toast(format!(
                    "Loaded {} ({} @ {src_rate} Hz)",
                    decoded.name,
                    format_duration(dur),
                ));
                self.decoded_audio = Some(decoded);
                self.scrub_preview_frame = None;
                self.source_params.kind = SourceKind::AudioFile;
                if self.decode_auto_play {
                    self.source_params.playing = true;
                }
                self.send_audio(AudioCommand::SetFile(Some(samples)));
                self.sync_source_params();
            }
            Err(err) => {
                #[cfg(not(target_arch = "wasm32"))]
                if !path.is_file() {
                    self.track_library.mark_missing(path);
                }
                self.audio_file_error = Some(err);
            }
        }
    }

    fn update_live_probe(&mut self) {
        let editor_hidden = if self.compact_layout {
            self.mobile_tab != MobileTab::Code
        } else {
            self.view_mode == ViewMode::Controls
        };
        if !self.editor_state.show_live_view || editor_hidden {
            return;
        }
        let Some(slot_idx) = self.selected_slot else {
            self.live_probe.clear();
            return;
        };
        let slot_id = self.slots[slot_idx].slot_id;
        if self.live_probe.slot_id() != slot_id {
            if let Some(compiled) = &self.slots[slot_idx].compiled_probe {
                self.live_probe.load(slot_id, compiled);
            } else {
                self.live_probe.clear();
                return;
            }
        }
        let rack_idx = self.slots[slot_idx]
            .rack_plugin_id
            .as_deref()
            .and_then(|id| self.rack_index_by_id(id));
        let (values, rack_on) = rack_idx.map_or((&[][..], false), |r_idx| {
            let eff = &self.rack.effects()[r_idx];
            (eff.values.as_slice(), eff.on)
        });
        self.live_probe.update_from_telemetry(
            &self.telemetry,
            values,
            rack_on && !self.bypass,
            self.source_params.playing,
        );
    }

    fn handle_compiled(
        &mut self,
        request_id: u64,
        slot_id: u64,
        source: &str,
        from_disk: bool,
        outcome: Result<Box<CompiledOutcome>, RefusalError>,
    ) {
        let Some(slot_idx) = self.slots.iter().position(|s| s.slot_id == slot_id) else {
            return;
        };
        if self.slots[slot_idx].latest_request_id != request_id {
            return;
        }
        self.slots[slot_idx].compiling = false;

        match outcome {
            Ok(compiled) => {
                let CompiledOutcome {
                    plugin,
                    stats,
                    probe,
                } = *compiled;
                let new_id = plugin.info.id.clone();
                let new_name = plugin.info.name.clone();
                let old_id = self.slots[slot_idx].rack_plugin_id.clone();
                let first_load = old_id.is_none();
                let auto_enable = self.slots[slot_idx].auto_enable_on_first_load;

                let mut prev_on = false;
                if let Some(prev) = &old_id {
                    if prev != &new_id {
                        if let Some(prev_idx) = self.rack_index_by_id(prev) {
                            prev_on = self.rack.effects()[prev_idx].on;
                            self.rack.remove(prev_idx);
                        }
                    }
                }

                match self.rack.add(source) {
                    Ok(rack_idx) => {
                        if first_load {
                            if let Some(saved_line) = self.pending_rack_entries.remove(&new_id) {
                                self.rack.restore(&saved_line);
                            } else if auto_enable {
                                self.rack.set_on(rack_idx, true);
                            }
                        } else if prev_on {
                            self.rack.set_on(rack_idx, true);
                        }
                        if self.selected_slot == Some(slot_idx) {
                            self.live_probe.load(slot_id, &probe);
                        }
                        let slot = &mut self.slots[slot_idx];
                        slot.title.clone_from(&new_name);
                        slot.rack_plugin_id = Some(new_id);
                        slot.last_valid_source = Some(source.to_string());
                        slot.stats = Some(stats);
                        slot.compiled_probe = Some(probe);
                        slot.refusal = None;
                        slot.auto_enable_on_first_load = false;
                        if from_disk {
                            self.set_toast(format!("Hot-reloaded {new_name}"));
                        }
                    }
                    Err(message) => {
                        self.slots[slot_idx].refusal = Some(RefusalError {
                            line: crate::loader::extract_error_line(&message),
                            stage: "Rack Add",
                            message,
                        });
                    }
                }
            }
            Err(err) => {
                self.slots[slot_idx].refusal = Some(err);
            }
        }
    }

    fn handle_shortcuts_and_drops(&mut self, ctx: &Context) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let dropped: Vec<PathBuf> = ctx.input(|i| {
                i.raw
                    .dropped_files
                    .iter()
                    .filter_map(|f| f.path.clone())
                    .collect()
            });
            let mut dropped_audio = Vec::new();
            for path in dropped {
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if path.is_file() && is_supported_audio_ext(&ext) {
                    dropped_audio.push(path);
                } else {
                    self.open_path(&path, true);
                }
            }
            if !dropped_audio.is_empty() {
                self.add_audio_tracks(&dropped_audio, None, true);
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let dropped: Vec<(String, Vec<u8>)> = ctx.input(|i| {
                i.raw
                    .dropped_files
                    .iter()
                    .filter_map(|f| {
                        let bytes = f.bytes.as_ref()?.to_vec();
                        Some((f.name.clone(), bytes))
                    })
                    .collect()
            });
            for (name, bytes) in dropped {
                let path = PathBuf::from(&name);
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if ext == "lua" {
                    match String::from_utf8(bytes) {
                        Ok(src) => self.open_lua_source(name, Some(path), src, true),
                        Err(_) => self.set_toast(format!("Could not decode UTF-8 in {name}")),
                    }
                } else if is_supported_audio_ext(&ext) {
                    self.web_audio_bytes.insert(path.clone(), bytes);
                    self.track_library.upsert(&path, None, None, None, true);
                    self.start_decode_audio(path, true);
                } else {
                    self.set_toast(format!("Unsupported dropped file: {name}"));
                }
            }
        }

        let cmd_s = ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S));
        let cmd_enter = ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
        let cmd_r = ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::R));
        let cmd_o = ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::O));
        let fmt_key = ctx.input_mut(|i| i.consume_key(Modifiers::SHIFT | Modifiers::ALT, Key::F));

        if fmt_key {
            if let Some(idx) = self.selected_slot {
                if self.format_slot(idx) {
                    self.set_toast("Formatted Lua script");
                }
            }
        }

        if cmd_s {
            if let Some(idx) = self.selected_slot {
                self.save_slot(idx, false);
            }
        }
        if cmd_enter {
            if let Some(idx) = self.selected_slot {
                self.dispatch_compile(idx, false);
            }
        }
        if cmd_r {
            if let Some(idx) = self.selected_slot {
                if self.slots[idx].path.is_some() {
                    self.reload_slot_from_disk(idx);
                } else {
                    self.dispatch_compile(idx, false);
                }
            }
        }
        if cmd_o {
            self.pick_and_open_lua();
        }

        // Space toggles play/pause and B toggles A/B dry/wet bypass when no text field has focus.
        if !ctx.wants_keyboard_input() {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space)) {
                self.source_params.playing = !self.source_params.playing;
                if self.source_params.playing {
                    if let Some(audio) = &self.audio {
                        audio.resume_if_suspended();
                    }
                }
                self.sync_source_params();
            }
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::B)) {
                self.bypass = !self.bypass;
                self.send_audio(AudioCommand::SetBypass(self.bypass));
            }
        }
    }

    #[cfg_attr(target_arch = "wasm32", allow(clippy::unused_self))]
    fn pick_and_open_lua(&mut self) {
        #[cfg(target_arch = "wasm32")]
        web_picker::rackkit_pick_files(".lua", true, false, "lua", "");
        #[cfg(not(target_arch = "wasm32"))]
        self.spawn_dialog(|| {
            rfd::FileDialog::new()
                .add_filter("Lua DSP Effect", &["lua"])
                .pick_files()
                .map_or(DialogResult::Cancelled, DialogResult::LuaFiles)
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn pick_and_open_folder(&mut self) {
        self.spawn_dialog(|| {
            rfd::FileDialog::new()
                .pick_folder()
                .map_or(DialogResult::Cancelled, DialogResult::LuaFolder)
        });
    }

    #[cfg_attr(
        target_arch = "wasm32",
        allow(clippy::needless_pass_by_value, clippy::unused_self)
    )]
    fn pick_and_open_audio(&mut self, target_group: Option<String>) {
        #[cfg(target_arch = "wasm32")]
        web_picker::rackkit_pick_files(
            ".wav,.flac,.mp3,.ogg,.m4a,.aac,.aiff,.aif,audio/*",
            true,
            false,
            "audio",
            target_group.as_deref().unwrap_or(""),
        );
        #[cfg(not(target_arch = "wasm32"))]
        self.spawn_dialog(move || {
            rfd::FileDialog::new()
                .add_filter(
                    "Audio Files",
                    &["wav", "flac", "mp3", "ogg", "m4a", "aac", "aiff", "aif"],
                )
                .pick_files()
                .map_or(DialogResult::Cancelled, |paths| DialogResult::AudioFiles {
                    group: target_group,
                    paths,
                })
        });
    }

    #[cfg_attr(target_arch = "wasm32", allow(clippy::unused_self))]
    fn pick_and_open_audio_folder(&mut self) {
        #[cfg(target_arch = "wasm32")]
        web_picker::rackkit_pick_files("", true, true, "audio_folder", "");
        #[cfg(not(target_arch = "wasm32"))]
        self.spawn_dialog(|| {
            rfd::FileDialog::new()
                .pick_folder()
                .map_or(DialogResult::Cancelled, DialogResult::AudioFolder)
        });
    }

    fn draw_top_bars(&mut self, ctx: &Context) {
        TopBottomPanel::top("transport_bar")
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(22, 25, 31))
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(42, 47, 56))),
            )
            .show(ctx, |ui| {
                self.draw_transport_row(ui);
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);
                self.draw_source_row(ui);
            });
    }

    fn draw_transport_row(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            paint_brand_icon(ui, 18.0);
            ui.label(
                RichText::new("rackkit-studio")
                    .strong()
                    .size(15.0)
                    .color(Color32::from_rgb(92, 224, 184)),
            );
            ui.hyperlink_to(
                RichText::new("Docs ↗")
                    .small()
                    .color(Color32::from_rgb(138, 162, 188)),
                "https://mattijsf.github.io/rackkit/",
            )
            .on_hover_text("Open rackkit guide & Lua DSP reference");
            ui.separator();

            // Play / Pause (fixed width so toggling never shifts the transport row)
            let play_label = if self.source_params.playing {
                "⏸ Pause"
            } else {
                "▶ Play"
            };
            let play_fill = if self.source_params.playing {
                Color32::from_rgb(32, 92, 72)
            } else {
                Color32::from_rgb(38, 45, 56)
            };
            if ui
                .add(
                    egui::Button::new(RichText::new(play_label).strong())
                        .min_size(egui::vec2(74.0, 0.0))
                        .fill(play_fill),
                )
                .on_hover_text("Play / Pause test signal (Space)")
                .clicked()
            {
                self.source_params.playing = !self.source_params.playing;
                if self.source_params.playing {
                    if let Some(audio) = &self.audio {
                        audio.resume_if_suspended();
                    }
                }
                self.sync_source_params();
            }

            if ui
                .button("⟲ Reset")
                .on_hover_text("Reset oscillator phase, PRNG seed, and audio file cursor to 0")
                .clicked()
            {
                self.send_audio(AudioCommand::ResetGenerator);
            }

            // Global A/B Bypass (fixed width so A/B toggling never shifts the right half of the bar)
            let bypass_fill = if self.bypass {
                Color32::from_rgb(162, 102, 28)
            } else {
                Color32::from_rgb(38, 45, 56)
            };
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(if self.bypass { "A/B: DRY" } else { "A/B: WET" }).strong(),
                    )
                    .min_size(egui::vec2(82.0, 0.0))
                    .fill(bypass_fill),
                )
                .on_hover_text("Instant clickless dry/wet bypass comparison (B)")
                .clicked()
            {
                self.bypass = !self.bypass;
                self.send_audio(AudioCommand::SetBypass(self.bypass));
            }

            ui.separator();

            // Master trim + safety limiter
            ui.label(RichText::new("Out:").small());
            let mut master = self.master_db;
            if ui
                .add(
                    egui::Slider::new(&mut master, -36.0..=6.0)
                        .fixed_decimals(1)
                        .suffix(" dB")
                        .max_decimals(1),
                )
                .changed()
            {
                self.master_db = master;
                self.send_audio(AudioCommand::SetMasterDb(master));
            }
            if ui
                .checkbox(&mut self.safety_limiter, "Limiter")
                .on_hover_text(
                    "Soft-limits speaker output above -0.7 dBFS; meters still report true pre-limiter peak/clip.",
                )
                .changed()
            {
                self.send_audio(AudioCommand::SetSafetyLimiter(self.safety_limiter));
            }

            ui.separator();
            self.draw_device_and_cpu_controls(ui);
        });
    }

    fn draw_device_and_cpu_controls(&mut self, ui: &mut Ui) {
        let mut device_changed = false;
        let mut rate_changed = false;
        if let Some(info) = self.audio.as_ref().map(|a| a.info.clone()) {
            ComboBox::from_id_salt("audio_device_combo")
                .width(140.0)
                .selected_text(&info.device_name)
                .show_ui(ui, |ui| {
                    for dev in &info.available_devices {
                        if ui.selectable_label(dev == &info.device_name, dev).clicked() {
                            self.selected_device = Some(dev.clone());
                            device_changed = true;
                        }
                    }
                });

            ComboBox::from_id_salt("sample_rate_combo")
                .width(84.0)
                .selected_text(format!("{} Hz", info.sample_rate))
                .show_ui(ui, |ui| {
                    for &rate in &info.supported_rates {
                        if ui
                            .selectable_label(rate == info.sample_rate, format!("{rate} Hz"))
                            .clicked()
                        {
                            self.preferred_rate = Some(rate);
                            rate_changed = true;
                        }
                    }
                });
        } else if ui.button("Retry Audio").clicked() {
            device_changed = true;
        }
        if device_changed || rate_changed {
            self.reconnect_audio();
        }

        // CPU % & alert pill
        let cpu = self.telemetry.cpu;
        let cpu_color = if self.telemetry.non_finite_alert || cpu.load_pct_ema > 80.0 {
            Color32::from_rgb(242, 86, 94)
        } else if cpu.load_pct_ema > 40.0 {
            Color32::from_rgb(242, 194, 72)
        } else {
            Color32::from_rgb(122, 214, 174)
        };
        let label = format!(
            "DSP {:.1}% ({:.0}/{:.0} µs)",
            cpu.load_pct_ema, cpu.dsp_micros_ema, cpu.budget_micros
        );
        ui.label(RichText::new(label).monospace().small().color(cpu_color))
            .on_hover_text(format!(
                "Audio-thread RackVoice::run() timing\n\
                 Peak load: {:.1}%  |  Overruns: {}\n\
                 Callback deadline: {:.1} ms ({:.0} µs)\n\n\
                 Ballpark single-effect rule of thumb (44.1/48 kHz):\n\
                 • Desktop: <25% leaves headroom for multi-effect chains\n\
                 • iPad / Flagship / WASM: ~2–3× desktop (~<8–10% here)\n\
                 • Mid-range ARM phone/tablet: ~4–6× desktop (~<4–5% here)\n\
                 • 96 kHz doubles DSP cost (~2.2× vs 44.1 kHz)",
                cpu.load_pct_peak,
                cpu.overruns,
                cpu.budget_micros / 1000.0,
                cpu.budget_micros,
            ));

        if self.telemetry.non_finite_alert
            && ui
                .add(
                    egui::Button::new(RichText::new("⚠ NaN/Inf Output").color(Color32::WHITE))
                        .fill(Color32::from_rgb(185, 42, 48)),
                )
                .on_hover_text("Graph emitted NaN or Inf (muted before speakers). Click to clear.")
                .clicked()
        {
            self.telemetry.clear_alerts();
        }
    }

    fn draw_source_row(&mut self, ui: &mut Ui) {
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Source:").strong().small());
            for kind in SourceKind::ALL {
                let selected = self.source_params.kind == kind;
                if ui.selectable_label(selected, kind.label()).clicked() {
                    self.source_params.kind = kind;
                    changed = true;
                    if kind == SourceKind::AudioFile
                        && self.decoded_audio.is_none()
                        && !self.decoding_audio
                    {
                        if let Some(path) = self.track_library.preferred_existing_path() {
                            self.load_saved_track(&path, self.source_params.playing);
                        } else if self.track_library.is_empty() {
                            self.pick_and_open_audio(None);
                        }
                    }
                }
            }

            ui.separator();

            if self.source_params.kind == SourceKind::Music {
                self.draw_music_controls(ui, &mut changed);
                ui.separator();
            }

            if self.source_params.kind != SourceKind::Silence {
                ui.label(RichText::new("Level:").small());
                if ui
                    .add(
                        egui::Slider::new(&mut self.source_params.level_db, -60.0..=0.0)
                            .fixed_decimals(1)
                            .suffix(" dB"),
                    )
                    .changed()
                {
                    changed = true;
                }
            }

            if self.source_params.kind.uses_frequency() {
                ui.label(RichText::new("Freq:").small());
                if ui
                    .add(
                        egui::Slider::new(&mut self.source_params.freq_hz, 20.0..=20_000.0)
                            .logarithmic(true)
                            .fixed_decimals(0)
                            .suffix(" Hz"),
                    )
                    .changed()
                {
                    changed = true;
                }
                for (hz, text) in [
                    (100.0, "100"),
                    (440.0, "440"),
                    (1000.0, "1k"),
                    (8000.0, "8k"),
                ] {
                    if ui.small_button(text).clicked() {
                        self.source_params.freq_hz = hz;
                        changed = true;
                    }
                }
            }

            if self.source_params.kind == SourceKind::LogSweep {
                ui.label(RichText::new("Period:").small());
                if ui
                    .add(
                        egui::Slider::new(&mut self.source_params.sweep_seconds, 1.0..=16.0)
                            .fixed_decimals(1)
                            .suffix(" s"),
                    )
                    .changed()
                {
                    changed = true;
                }
            }

            if self.source_params.kind == SourceKind::Impulse {
                if ui
                    .button("⚡ Fire Once")
                    .on_hover_text("Fire a single-sample impulse now (works even when paused)")
                    .clicked()
                {
                    if let Some(audio) = &self.audio {
                        audio.resume_if_suspended();
                    }
                    self.impulse_animate_until = Some(Instant::now() + Duration::from_secs(6));
                    self.send_audio(AudioCommand::TriggerImpulse);
                }
                ui.label(RichText::new("Every:").small());
                if ui
                    .add(
                        egui::Slider::new(&mut self.source_params.impulse_seconds, 0.25..=6.0)
                            .fixed_decimals(2)
                            .suffix(" s"),
                    )
                    .changed()
                {
                    changed = true;
                }
            }

            if self.source_params.kind.uses_channel_mode() {
                ui.separator();
                for mode in ChannelMode::ALL {
                    if ui
                        .selectable_label(self.source_params.channel_mode == mode, mode.label())
                        .clicked()
                    {
                        self.source_params.channel_mode = mode;
                        changed = true;
                    }
                }
            }

            if self.source_params.kind == SourceKind::AudioFile {
                self.draw_audio_file_controls(ui, &mut changed);
            }
        });

        if changed {
            self.sync_source_params();
        }
    }

    fn draw_music_controls(&mut self, ui: &mut Ui, changed: &mut bool) {
        ui.label(RichText::new("Scene:").small());
        for style in MusicStyle::ALL {
            let selected = self.source_params.music_style == style;
            if ui
                .selectable_label(selected, style.label())
                .on_hover_text(style.description())
                .clicked()
            {
                self.source_params.music_style = style;
                *changed = true;
            }
        }
    }

    fn draw_top_track_switcher(&mut self, ui: &mut Ui) {
        let mut pick_track: Option<PathBuf> = None;
        let active_label = self
            .decoded_audio
            .as_ref()
            .map_or_else(|| "Select Track…".to_string(), |d| d.name.clone());
        let active_path = self.decoded_audio.as_ref().map(|d| d.path.as_path());
        ComboBox::from_id_salt("saved_tracks_combo")
            .width(195.0)
            .selected_text(active_label)
            .show_ui(ui, |ui| {
                let groups = self.track_library.groups();
                let mut showed_group = false;
                for group in groups {
                    let members: Vec<&crate::tracks::SavedTrack> = self
                        .track_library
                        .tracks()
                        .iter()
                        .filter(|t| t.group.as_deref() == Some(group.as_str()))
                        .collect();
                    if members.is_empty() {
                        continue;
                    }
                    if showed_group {
                        ui.separator();
                    }
                    showed_group = true;
                    ui.label(
                        RichText::new(group)
                            .small()
                            .strong()
                            .color(Color32::from_rgb(138, 176, 170)),
                    );
                    for track in members {
                        draw_combo_track_item(ui, track, active_path, &mut pick_track);
                    }
                }
                let ungrouped: Vec<&crate::tracks::SavedTrack> = self
                    .track_library
                    .tracks()
                    .iter()
                    .filter(|t| t.group.is_none())
                    .collect();
                if !ungrouped.is_empty() {
                    if showed_group {
                        ui.separator();
                        ui.label(RichText::new("Ungrouped").small().strong().weak());
                    }
                    for track in ungrouped {
                        draw_combo_track_item(ui, track, active_path, &mut pick_track);
                    }
                }
            });
        if let Some(path) = pick_track {
            self.load_saved_track(&path, true);
        }
    }

    fn draw_audio_file_controls(&mut self, ui: &mut Ui, changed: &mut bool) {
        if !self.track_library.tracks().is_empty() {
            self.draw_top_track_switcher(ui);
        }

        let mut add_files = false;
        let mut add_folder = false;
        ui.menu_button("+", |ui| {
            if ui.button("Add Files…").clicked() {
                add_files = true;
                ui.close_menu();
            }
            if ui.button("Import Folder as Group…").clicked() {
                add_folder = true;
                ui.close_menu();
            }
        })
        .response
        .on_hover_text(
            "Add audio files or import a folder (manage groups in Audio Tracks sidebar)",
        );
        if add_files {
            self.pick_and_open_audio(None);
        } else if add_folder {
            self.pick_and_open_audio_folder();
        }

        if self.decoding_audio {
            ui.spinner();
            ui.label(RichText::new("Decoding…").small());
        } else if let Some(decoded) = self.decoded_audio.clone() {
            if ui
                .checkbox(&mut self.source_params.loop_file, "Loop")
                .changed()
            {
                *changed = true;
            }
            let total = decoded.frames().max(1);
            let mut pos = self
                .scrub_preview_frame
                .unwrap_or(self.telemetry.file_frame)
                .min(total);
            let slider_resp = ui.add(
                egui::Slider::new(&mut pos, 0..=total)
                    .show_value(false)
                    .clamping(egui::SliderClamping::Always),
            );
            if slider_resp.dragged() {
                // Preview target position smoothly while dragging without chopping live audio.
                self.scrub_preview_frame = Some(pos);
            } else if slider_resp.drag_stopped() {
                let commit = self.scrub_preview_frame.take().unwrap_or(pos).min(total);
                self.telemetry.file_frame = commit;
                self.send_audio(AudioCommand::SeekFile(commit));
            } else if slider_resp.changed() {
                // Single click on track bar or keyboard arrow nudge: commit immediately.
                self.scrub_preview_frame = None;
                self.telemetry.file_frame = pos;
                self.send_audio(AudioCommand::SeekFile(pos));
            } else {
                self.scrub_preview_frame = None;
            }
            let cur_s = pos as f32 / decoded.target_sample_rate.max(1) as f32;
            let dur_s = decoded.duration_secs();
            ui.label(
                RichText::new(format!(
                    "{} / {}",
                    format_duration(cur_s),
                    format_duration(dur_s)
                ))
                .small()
                .monospace(),
            );
        } else if self.track_library.tracks().is_empty() {
            ui.label(
                RichText::new("Drop WAV/FLAC/MP3/OGG/M4A files or click +")
                    .small()
                    .weak(),
            );
        }
        if let Some(err) = &self.audio_file_error {
            ui.label(
                RichText::new(err)
                    .small()
                    .color(Color32::from_rgb(242, 110, 110)),
            );
        }
    }

    fn draw_sidebar(&mut self, ctx: &Context) {
        let panel_resp = SidePanel::left("effects_sidebar")
            .default_width(245.0)
            .min_width(195.0)
            .max_width(480.0)
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(20, 22, 28))
                    .inner_margin(egui::Margin::same(10))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(40, 45, 54))),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Open .lua…").clicked() {
                        self.pick_and_open_lua();
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    if ui.button("Folder…").clicked() {
                        self.pick_and_open_folder();
                    }
                    ui.menu_button("+ New", |ui| {
                        for tpl in TEMPLATES {
                            if ui.button(tpl.name).clicked() {
                                self.create_from_template(tpl, true);
                                ui.close_menu();
                            }
                        }
                    });
                });

                ui.add_space(8.0);
                let splitter_h = 12.0;
                let min_loaded_h = 68.0;
                let min_tracks_h = 68.0;
                let min_library_h = 84.0;
                let total_avail = ui.available_height();

                let max_loaded_h = (total_avail - splitter_h * 2.0 - min_tracks_h - min_library_h)
                    .max(min_loaded_h);
                let loaded_h = self.sidebar_loaded_height.clamp(min_loaded_h, max_loaded_h);

                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), loaded_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_height(loaded_h);
                        self.draw_loaded_effects_sidebar(ui);
                    },
                );

                draw_horizontal_splitter(
                    ui,
                    "loaded_tracks_splitter",
                    &mut self.sidebar_loaded_height,
                    min_loaded_h,
                    max_loaded_h,
                    135.0,
                    "Drag to resize Loaded Effects / Audio Tracks (double-click to reset)",
                );

                let avail_after_loaded = ui.available_height();
                let max_tracks_h =
                    (avail_after_loaded - splitter_h - min_library_h).max(min_tracks_h);
                let tracks_h = self.sidebar_tracks_height.clamp(min_tracks_h, max_tracks_h);

                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), tracks_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_height(tracks_h);
                        self.draw_audio_tracks_sidebar(ui);
                    },
                );

                draw_horizontal_splitter(
                    ui,
                    "tracks_library_splitter",
                    &mut self.sidebar_tracks_height,
                    min_tracks_h,
                    max_tracks_h,
                    220.0,
                    "Drag to resize Audio Tracks / Library (double-click to reset)",
                );

                self.draw_library_browser(ui);
            });

        let rect = panel_resp.response.rect;
        paint_border_pill_vertical(ctx, rect.right(), rect.y_range());
    }

    fn draw_loaded_effects_sidebar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let heading = if self.slots.is_empty() {
                "LOADED EFFECTS".to_string()
            } else {
                format!("LOADED EFFECTS ({})", self.slots.len())
            };
            ui.label(RichText::new(heading).small().strong().weak());
            if self.slots.len() > 1 {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new("drag to reorder").small().weak().italics());
                });
            }
        });
        ui.add_space(4.0);

        let mut action: Option<LoadedEffectAction> = None;
        let mut row_rects: Vec<egui::Rect> = Vec::with_capacity(self.slots.len());
        let slot_count = self.slots.len();

        ScrollArea::vertical()
            .id_salt("loaded_slots_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if self.slots.is_empty() {
                    ui.label(
                        RichText::new("Drop a .lua file or pick one below.")
                            .small()
                            .weak()
                            .italics(),
                    );
                    return;
                }
                for (idx, slot) in self.slots.iter().enumerate() {
                    let is_selected = self.selected_slot == Some(idx);
                    let is_dragged = self.dragging_slot == Some(idx);
                    let rack_on = slot
                        .rack_plugin_id
                        .as_deref()
                        .and_then(|id| self.rack_index_by_id(id))
                        .is_some_and(|r| self.rack.effects()[r].on);
                    let rect = draw_loaded_effect_row(
                        ui,
                        idx,
                        slot_count,
                        slot,
                        is_selected,
                        is_dragged,
                        rack_on,
                        &mut action,
                    );
                    row_rects.push(rect);
                }

                if let Some(from_idx) = self.dragging_slot {
                    self.handle_effect_drag_overlay(ui, from_idx, &row_rects, &mut action);
                }
            });

        if let Some(act) = action {
            self.apply_loaded_effect_action(act);
        }
    }

    fn handle_effect_drag_overlay(
        &mut self,
        ui: &Ui,
        from_idx: usize,
        row_rects: &[egui::Rect],
        action: &mut Option<LoadedEffectAction>,
    ) {
        if ui.ctx().input(|i| i.key_pressed(Key::Escape)) {
            self.dragging_slot = None;
            return;
        }
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);

        let pointer_pos = ui.ctx().input(|i| i.pointer.interact_pos());
        let any_down = ui.ctx().input(|i| i.pointer.any_down());

        if let Some(pos) = pointer_pos {
            let insert_pos = row_rects.iter().filter(|r| r.center().y < pos.y).count();
            let target_idx = if insert_pos > from_idx {
                insert_pos.saturating_sub(1)
            } else {
                insert_pos
            }
            .min(row_rects.len().saturating_sub(1));

            if target_idx != from_idx && !row_rects.is_empty() {
                let y = if insert_pos < row_rects.len() {
                    row_rects[insert_pos].top() - 1.0
                } else {
                    row_rects[row_rects.len() - 1].bottom() + 1.0
                };
                let left = row_rects[0].left();
                let right = row_rects[0].right();
                let accent = Color32::from_rgb(92, 232, 188);
                ui.painter().line_segment(
                    [egui::pos2(left, y), egui::pos2(right, y)],
                    Stroke::new(2.5_f32, accent),
                );
                ui.painter().circle_filled(egui::pos2(left, y), 3.0, accent);
                ui.painter()
                    .circle_filled(egui::pos2(right, y), 3.0, accent);
            }

            if let Some(slot) = self.slots.get(from_idx) {
                egui::Area::new(egui::Id::new("drag_effect_ghost"))
                    .order(egui::Order::Tooltip)
                    .interactable(false)
                    .fixed_pos(pos + egui::vec2(12.0, -12.0))
                    .show(ui.ctx(), |ui| {
                        Frame::new()
                            .fill(Color32::from_rgba_premultiplied(24, 58, 52, 235))
                            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(92, 232, 188)))
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(egui::Margin::symmetric(8, 3))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(&slot.title)
                                        .small()
                                        .strong()
                                        .color(Color32::from_rgb(198, 248, 228)),
                                );
                            });
                    });
            }

            if !any_down {
                self.dragging_slot = None;
                if target_idx != from_idx {
                    *action = Some(LoadedEffectAction::Reorder {
                        from: from_idx,
                        to: target_idx,
                    });
                }
            }
        } else if !any_down {
            self.dragging_slot = None;
        }
    }

    fn apply_loaded_effect_action(&mut self, action: LoadedEffectAction) {
        match action {
            LoadedEffectAction::Select(idx) => self.selected_slot = Some(idx),
            LoadedEffectAction::Remove(idx) => self.remove_slot(idx),
            LoadedEffectAction::ToggleRack { id, on } => {
                if let Some(r_idx) = self.rack_index_by_id(&id) {
                    self.rack.set_on(r_idx, on);
                }
            }
            LoadedEffectAction::StartDrag(idx) => self.dragging_slot = Some(idx),
            LoadedEffectAction::Reorder { from, to } => self.reorder_slot(from, to),
        }
    }

    fn draw_track_cleanup_menu(&mut self, ui: &mut Ui, label: &str) {
        let total = self.track_library.tracks().len();
        let groups_count = self.track_library.groups().len();
        let missing = self.track_library.missing_count();
        let mut do_clean_missing = false;
        let mut do_clear_all = false;
        let mut do_refresh = false;
        ui.menu_button(RichText::new(label).small(), |ui| {
            let miss_label = if missing > 0 {
                format!("Clean Missing ({missing})")
            } else {
                "Clean Missing".to_string()
            };
            if ui
                .button(miss_label)
                .on_hover_text("Check disk and remove saved tracks whose files no longer exist")
                .clicked()
            {
                do_clean_missing = true;
                ui.close_menu();
            }
            let clear_label = if groups_count > 0 {
                format!("Clear All ({total} tracks, {groups_count} groups)")
            } else {
                format!("Clear All ({total})")
            };
            if ui
                .button(clear_label)
                .on_hover_text("Remove all saved audio track references and groups")
                .clicked()
            {
                do_clear_all = true;
                ui.close_menu();
            }
            ui.separator();
            if ui.button("Refresh Status").clicked() {
                do_refresh = true;
                ui.close_menu();
            }
        })
        .response
        .on_hover_text("Clean missing tracks, clear library, or refresh disk status");
        if do_clean_missing {
            self.cleanup_missing_tracks();
        } else if do_clear_all {
            self.clear_all_tracks();
        } else if do_refresh {
            let count = self.track_library.refresh_existence();
            if count > 0 {
                self.set_toast(format!("{count} saved track(s) missing on disk"));
            } else {
                self.set_toast("All saved tracks verified on disk");
            }
        }
    }

    fn draw_audio_tracks_header(&mut self, ui: &mut Ui) {
        let total = self.track_library.tracks().len();
        let missing = self.track_library.missing_count();
        let mut add_files = false;
        let mut add_folder = false;
        let mut toggle_new_group = false;

        ui.horizontal(|ui| {
            ui.spacing_mut().button_padding = egui::vec2(5.0, 2.0);
            let heading = if total > 0 {
                format!("AUDIO TRACKS ({total})")
            } else {
                "AUDIO TRACKS".to_string()
            };
            ui.label(RichText::new(heading).small().strong().weak());
            if missing > 0 {
                ui.label(
                    RichText::new(format!("⚠ {missing}"))
                        .small()
                        .color(Color32::from_rgb(245, 166, 92)),
                )
                .on_hover_text("Some saved tracks no longer exist on disk");
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if !self.track_library.is_empty() {
                    self.draw_track_cleanup_menu(ui, "Clean");
                }
                ui.menu_button(RichText::new("+ Add").small(), |ui| {
                    if ui
                        .button("Add Files…")
                        .on_hover_text("Add one or more audio files")
                        .clicked()
                    {
                        add_files = true;
                        ui.close_menu();
                    }
                    if ui
                        .button("Import Folder as Group…")
                        .on_hover_text("Import all audio files in a folder into a named group")
                        .clicked()
                    {
                        add_folder = true;
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui
                        .button("New Group…")
                        .on_hover_text("Create an empty named group")
                        .clicked()
                    {
                        toggle_new_group = true;
                        ui.close_menu();
                    }
                })
                .response
                .on_hover_text("Add audio files, import a folder, or create a group");
            });
        });

        if add_files {
            self.pick_and_open_audio(None);
        } else if add_folder {
            self.pick_and_open_audio_folder();
        } else if toggle_new_group {
            self.creating_track_group = !self.creating_track_group;
            self.new_group_name.clear();
        }
    }

    fn draw_audio_tracks_sidebar(&mut self, ui: &mut Ui) {
        self.draw_audio_tracks_header(ui);

        if self.creating_track_group {
            self.draw_new_group_inline(ui);
        }

        ui.add_space(4.0);
        let mut action: Option<TrackSidebarAction> = None;
        let groups: Vec<String> = self.track_library.groups().to_vec();
        let loaded_path = self.decoded_audio.as_ref().map(|d| d.path.as_path());
        let active_is_file = self.source_params.kind == SourceKind::AudioFile;

        ScrollArea::vertical()
            .id_salt("saved_tracks_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.spacing_mut().indent = 10.0;
                if self.track_library.is_empty() {
                    ui.label(
                        RichText::new("Use + Add or drop audio files/folders here.")
                            .small()
                            .weak()
                            .italics(),
                    );
                    return;
                }

                for group in &groups {
                    let members: Vec<usize> = self
                        .track_library
                        .tracks()
                        .iter()
                        .enumerate()
                        .filter_map(|(i, t)| {
                            (t.group.as_deref() == Some(group.as_str())).then_some(i)
                        })
                        .collect();
                    draw_sidebar_track_group(
                        ui,
                        group,
                        &members,
                        self.track_library.tracks(),
                        &groups,
                        &mut self.renaming_group,
                        active_is_file,
                        loaded_path,
                        &mut action,
                    );
                }

                let ungrouped: Vec<usize> = self
                    .track_library
                    .tracks()
                    .iter()
                    .enumerate()
                    .filter_map(|(i, t)| t.group.is_none().then_some(i))
                    .collect();
                draw_sidebar_ungrouped_tracks(
                    ui,
                    &ungrouped,
                    self.track_library.tracks(),
                    &groups,
                    active_is_file,
                    loaded_path,
                    &mut action,
                );
            });

        if let Some(act) = action {
            self.apply_track_sidebar_action(act);
        }
    }

    fn draw_new_group_inline(&mut self, ui: &mut Ui) {
        ui.add_space(3.0);
        let mut commit = false;
        let mut cancel = false;
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 62.0).max(60.0);
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.new_group_name)
                    .desired_width(width)
                    .hint_text("Group name…"),
            );
            if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                commit = true;
            }
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                cancel = true;
            }
            if ui.small_button("Add").clicked() {
                commit = true;
            }
            if ui.small_button("×").on_hover_text("Cancel").clicked() {
                cancel = true;
            }
        });
        if commit {
            if let Some(created) = self.track_library.create_group(&self.new_group_name) {
                self.set_toast(format!("Created group \"{created}\""));
                self.creating_track_group = false;
                self.new_group_name.clear();
            }
        } else if cancel {
            self.creating_track_group = false;
            self.new_group_name.clear();
        }
    }

    fn apply_track_sidebar_action(&mut self, action: TrackSidebarAction) {
        match action {
            TrackSidebarAction::Load(path) => self.load_saved_track(&path, true),
            TrackSidebarAction::RemoveTrack(idx) => self.remove_saved_track(idx),
            TrackSidebarAction::MoveTrack { idx, group } => {
                self.track_library.set_track_group(idx, group.as_deref());
                if let Some(track) = self.track_library.tracks().get(idx) {
                    let target = group.as_deref().unwrap_or("Ungrouped");
                    self.set_toast(format!("Moved {} to {target}", track.name));
                }
            }
            TrackSidebarAction::AddFilesToGroup(group) => self.pick_and_open_audio(Some(group)),
            TrackSidebarAction::StartRenameGroup(group) => {
                self.renaming_group = Some((group.clone(), group));
            }
            TrackSidebarAction::CommitRenameGroup { old, new_name } => {
                if self.track_library.rename_group(&old, &new_name) {
                    self.set_toast(format!(
                        "Renamed group \"{old}\" to \"{}\"",
                        new_name.trim()
                    ));
                }
                self.renaming_group = None;
            }
            TrackSidebarAction::CancelRenameGroup => {
                self.renaming_group = None;
            }
            TrackSidebarAction::Ungroup(group) => {
                let moved = self.track_library.ungroup(&group);
                if self
                    .renaming_group
                    .as_ref()
                    .is_some_and(|(old, _)| old == &group)
                {
                    self.renaming_group = None;
                }
                self.set_toast(format!("Ungrouped \"{group}\" ({moved} track(s) kept)"));
            }
            TrackSidebarAction::DeleteGroup(group) => {
                if self
                    .renaming_group
                    .as_ref()
                    .is_some_and(|(old, _)| old == &group)
                {
                    self.renaming_group = None;
                }
                self.delete_track_group(&group);
            }
        }
    }

    fn draw_library_browser(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("LIBRARY").small().strong().weak());
        if self.library.is_empty() {
            ui.label(
                RichText::new("No local effects/ folder found.")
                    .small()
                    .weak()
                    .italics(),
            );
            return;
        }
        let mut clicked_entry: Option<LibraryEntry> = None;
        ScrollArea::vertical()
            .id_salt("library_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for category in ["Effects", "Test Fixtures"] {
                    let entries: Vec<&LibraryEntry> = self
                        .library
                        .iter()
                        .filter(|e| e.category == category)
                        .collect();
                    if entries.is_empty() {
                        continue;
                    }
                    egui::CollapsingHeader::new(RichText::new(category).small().strong())
                        .id_salt(("rackkit_library_cat", category))
                        .default_open(category == "Effects")
                        .show(ui, |ui| {
                            for entry in entries {
                                let is_loaded = self
                                    .slots
                                    .iter()
                                    .any(|s| s.path.as_deref() == Some(entry.path.as_path()));
                                let label = if is_loaded {
                                    RichText::new(format!("• {}", entry.name))
                                        .color(Color32::from_rgb(138, 226, 198))
                                } else {
                                    RichText::new(&entry.name)
                                };
                                if ui
                                    .selectable_label(false, label)
                                    .on_hover_text(entry.path.display().to_string())
                                    .clicked()
                                {
                                    clicked_entry = Some(entry.clone());
                                }
                            }
                        });
                }
            });
        if let Some(entry) = clicked_entry {
            self.open_library_entry(&entry, true);
        }
    }

    fn draw_bottom_visualizers(&mut self, ctx: &Context) {
        let panel_resp = TopBottomPanel::bottom("visualizers_dock")
            .resizable(true)
            .default_height(250.0)
            .min_height(190.0)
            .max_height(440.0)
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(19, 22, 28))
                    .inner_margin(egui::Margin::same(8))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(40, 45, 54))),
            )
            .show(ctx, |ui| {
                self.draw_analyzer_toolbar(ui, true, false);

                ui.add_space(4.0);
                let sr = self.active_sample_rate();
                ui.horizontal_top(|ui| {
                    if draw_stereo_meters(ui, &self.telemetry) {
                        self.telemetry.clear_alerts();
                    }
                    ui.add_space(6.0);
                    let splitter_w = 12.0;
                    let remaining = (ui.available_width() - splitter_w).max(260.0);
                    let min_pane_w = 150.0_f32.min(remaining * 0.4);
                    let left_w = (remaining * self.analyzer_split_fraction)
                        .clamp(min_pane_w, (remaining - min_pane_w).max(min_pane_w));
                    let right_w = (remaining - left_w).max(min_pane_w);
                    let avail_h = ui.available_height();

                    ui.allocate_ui_with_layout(
                        egui::Vec2::new(left_w, avail_h),
                        egui::Layout::top_down(egui::Align::LEFT),
                        |ui| {
                            draw_view_selector_row(ui, &mut self.left_analyzer);
                            ui.add_space(3.0);
                            draw_analyzer_pane(
                                ui,
                                self.left_analyzer,
                                &self.telemetry,
                                self.scope_opts,
                                self.analyzer_opts,
                                &mut self.spectro_cache,
                                sr,
                            );
                        },
                    );
                    draw_vertical_splitter(
                        ui,
                        "analyzers_split_divider",
                        avail_h,
                        remaining,
                        &mut self.analyzer_split_fraction,
                        0.22,
                        0.78,
                        0.50,
                        "Drag to resize Left / Right Analyzers (double-click to reset)",
                    );
                    ui.allocate_ui_with_layout(
                        egui::Vec2::new(right_w, avail_h),
                        egui::Layout::top_down(egui::Align::LEFT),
                        |ui| {
                            draw_view_selector_row(ui, &mut self.right_analyzer);
                            ui.add_space(3.0);
                            draw_analyzer_pane(
                                ui,
                                self.right_analyzer,
                                &self.telemetry,
                                self.scope_opts,
                                self.analyzer_opts,
                                &mut self.spectro_cache,
                                sr,
                            );
                        },
                    );
                });
            });

        let rect = panel_resp.response.rect;
        paint_border_pill_horizontal(ctx, rect.top(), rect.x_range());
    }

    fn draw_analyzer_toolbar(&mut self, ui: &mut Ui, dual_visible: bool, allow_dual_toggle: bool) {
        let has_scope = self.left_analyzer == AnalyzerView::Scope
            || (dual_visible && self.right_analyzer == AnalyzerView::Scope);
        let has_history = self.left_analyzer.uses_history_span()
            || (dual_visible && self.right_analyzer.uses_history_span());
        let has_spectro = self.left_analyzer == AnalyzerView::Spectrogram
            || (dual_visible && self.right_analyzer == AnalyzerView::Spectrogram);

        ui.horizontal_wrapped(|ui| {
            if self.compact_layout {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.spacing_mut().button_padding = egui::vec2(5.0, 2.0);
            } else {
                ui.label(RichText::new("ANALYZERS").small().strong().weak());
                ui.separator();
            }
            ui.checkbox(&mut self.telemetry.frozen, "Freeze");
            let dry_lbl = if self.compact_layout {
                "Dry"
            } else {
                "Dry Overlay"
            };
            let peak_lbl = if self.compact_layout {
                "Peak"
            } else {
                "Peak Hold"
            };
            ui.checkbox(&mut self.analyzer_opts.show_dry, dry_lbl);
            self.scope_opts.show_dry = self.analyzer_opts.show_dry;
            ui.checkbox(&mut self.analyzer_opts.show_peak_hold, peak_lbl);
            if allow_dual_toggle {
                ui.checkbox(&mut self.mobile_dual_analyzers, "Dual");
            }

            if has_history {
                ui.separator();
                ui.label(RichText::new("Span:").small());
                for secs in [5usize, 10, 20] {
                    if ui
                        .selectable_label(
                            self.analyzer_opts.history_seconds == secs,
                            format!("{secs}s"),
                        )
                        .clicked()
                    {
                        self.analyzer_opts.history_seconds = secs;
                    }
                }
            }

            if has_spectro {
                ui.separator();
                ui.label(RichText::new("Spectro:").small());
                if ui
                    .selectable_label(!self.analyzer_opts.spectro_diff_mode, "Wet")
                    .clicked()
                {
                    self.analyzer_opts.spectro_diff_mode = false;
                }
                if ui
                    .selectable_label(self.analyzer_opts.spectro_diff_mode, "Wet−Dry Diff")
                    .on_hover_text("Highlight frequency boosts (green/gold) and cuts (blue/pink)")
                    .clicked()
                {
                    self.analyzer_opts.spectro_diff_mode = true;
                }
            }

            if has_scope {
                ui.separator();
                ui.checkbox(&mut self.scope_opts.trigger_enabled, "Trigger");
                ui.checkbox(&mut self.scope_opts.show_right, "Right Ch");
                ui.label(RichText::new("Window:").small());
                for frames in [256usize, 512, 1024, 2048] {
                    if ui
                        .selectable_label(
                            self.scope_opts.window_frames == frames,
                            format!("{frames}"),
                        )
                        .clicked()
                    {
                        self.scope_opts.window_frames = frames;
                    }
                }
            }

            if !self.compact_layout {
                ui.separator();
            }
            if ui
                .small_button("Clear")
                .on_hover_text("Reset peak holds, clips, loudness histogram, and scrolling history")
                .clicked()
            {
                self.telemetry.clear_history();
            }
        });
    }

    fn draw_center_workspace(&mut self, ctx: &Context) {
        CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(24, 27, 34))
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ctx, |ui| {
                if let Some(err) = &self.audio_error {
                    draw_error_banner(
                        ui,
                        "Audio Output Unavailable",
                        None,
                        err,
                        Some("Use 'Retry Audio' in the top bar once an audio device is available."),
                    );
                    ui.add_space(8.0);
                }

                let Some(slot_idx) = self.selected_slot else {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            RichText::new("Select or drop a .lua effect script to begin.")
                                .weak()
                                .size(15.0),
                        );
                    });
                    return;
                };

                self.draw_slot_header(ui, slot_idx);
                ui.add_space(6.0);
                self.draw_slot_diagnostics(ui, slot_idx, self.view_mode == ViewMode::Controls);

                match self.view_mode {
                    ViewMode::Controls => {
                        self.draw_controls_pane(ui, slot_idx);
                    }
                    ViewMode::Editor => {
                        self.draw_editor_pane(ui, slot_idx);
                    }
                    ViewMode::Split => {
                        let avail = ui.available_size();
                        let splitter_w = 12.0;
                        let usable_w = (avail.x - splitter_w).max(360.0);
                        let min_left = 220.0_f32.min(usable_w * 0.4);
                        let min_right = 220.0_f32.min(usable_w * 0.4);
                        let left_w = (usable_w * self.split_controls_fraction)
                            .clamp(min_left, (usable_w - min_right).max(min_left));
                        let right_w = (usable_w - left_w).max(min_right);
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.allocate_ui_with_layout(
                                egui::Vec2::new(left_w, avail.y),
                                egui::Layout::top_down(egui::Align::LEFT),
                                |ui| self.draw_controls_pane(ui, slot_idx),
                            );
                            draw_vertical_splitter(
                                ui,
                                "workspace_controls_editor_splitter",
                                avail.y,
                                usable_w,
                                &mut self.split_controls_fraction,
                                0.18,
                                0.78,
                                0.42,
                                "Drag to resize Controls / Code (double-click to reset)",
                            );
                            ui.allocate_ui_with_layout(
                                egui::Vec2::new(right_w, avail.y),
                                egui::Layout::top_down(egui::Align::LEFT),
                                |ui| self.draw_editor_pane(ui, slot_idx),
                            );
                        });
                    }
                }
            });
    }

    fn draw_slot_header(&mut self, ui: &mut Ui, slot_idx: usize) {
        let mut trigger_verify = false;
        let mut toggle_effect: Option<(usize, bool)> = None;

        let rack_idx = self.slots[slot_idx]
            .rack_plugin_id
            .as_deref()
            .and_then(|id| self.rack_index_by_id(id));

        ui.horizontal_wrapped(|ui| {
            if let Some(r_idx) = rack_idx {
                let effect = &self.rack.effects()[r_idx];
                let mut on = effect.on;
                if ui.checkbox(&mut on, "").changed() {
                    toggle_effect = Some((r_idx, on));
                }
                ui.label(RichText::new(&effect.plugin.info.name).strong().size(17.0));
                if !effect.plugin.info.version.is_empty() {
                    ui.label(
                        RichText::new(format!("v{}", effect.plugin.info.version))
                            .monospace()
                            .small()
                            .weak(),
                    );
                }
                if !effect.plugin.info.author.is_empty() {
                    ui.label(
                        RichText::new(format!("by {}", effect.plugin.info.author))
                            .small()
                            .weak(),
                    );
                }
            } else {
                ui.label(RichText::new(&self.slots[slot_idx].title).strong().size(17.0));
            }

            if let Some(stats) = &self.slots[slot_idx].stats {
                ui.separator();
                let (instr_label, instr_color, instr_tip) = format_instr_badge(stats);
                ui.label(
                    RichText::new(instr_label)
                        .monospace()
                        .small()
                        .color(instr_color),
                )
                .on_hover_text(instr_tip);
                let block_color = if stats.block >= 32 {
                    Color32::from_rgb(96, 220, 168)
                } else {
                    Color32::from_rgb(242, 194, 86)
                };
                ui.label(
                    RichText::new(format!("block={}", stats.block))
                        .monospace()
                        .small()
                        .color(block_color),
                )
                .on_hover_text(
                    "Frames processed per instruction block (32 = vectorized; 1 = frame-by-frame due to feedback or modulated delay).",
                );
                ui.label(
                    RichText::new(format!("{:.1} ms load", stats.load_ms))
                        .monospace()
                        .small()
                        .weak(),
                );
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for (mode, label) in [
                    (ViewMode::Editor, "Code"),
                    (ViewMode::Controls, "Controls"),
                    (ViewMode::Split, "Split"),
                ] {
                    if ui.selectable_label(self.view_mode == mode, label).clicked() {
                        self.view_mode = mode;
                    }
                }
                ui.separator();
                let verifying = self.slots[slot_idx].verifying;
                if verifying {
                    ui.spinner();
                    ui.label(RichText::new("Verifying…").small());
                } else if ui
                    .button("✔ Verify & Bench")
                    .on_hover_text(
                        "Run repeatable multi-rate build checks, block-vs-frame bit-exactness, and 10s CPU benchmark",
                    )
                    .clicked()
                {
                    trigger_verify = true;
                }
            });
        });

        if let Some(r_idx) = rack_idx {
            let about = &self.rack.effects()[r_idx].plugin.info.about;
            if !about.is_empty() {
                ui.label(RichText::new(about).small().weak());
            }
        }

        if let Some((r_idx, on)) = toggle_effect {
            self.rack.set_on(r_idx, on);
        }
        if trigger_verify {
            self.start_verify(slot_idx);
        }
    }

    fn draw_slot_diagnostics(&mut self, ui: &mut Ui, slot_idx: usize, show_refusal_banner: bool) {
        // When the editor is visible (Code/Split), refusal errors render inside the editor's
        // fixed-height diagnostic footer so typing never shifts the code layout.
        if show_refusal_banner {
            let refusal = self.slots[slot_idx].refusal.clone();
            let has_running_fallback = self.slots[slot_idx].rack_plugin_id.is_some();
            if let Some(err) = refusal {
                let note = if has_running_fallback {
                    Some("Audio continues running with the last valid compiled graph.")
                } else {
                    None
                };
                draw_error_banner(ui, err.stage, err.line, &err.message, note);
                if self.compact_layout && self.mobile_tab != MobileTab::Code {
                    ui.add_space(4.0);
                    if ui.button("Open in Code").clicked() {
                        self.mobile_tab = MobileTab::Code;
                    }
                }
                ui.add_space(6.0);
            }
        }

        // Also surface Rack::rebuild runtime errors (e.g. failed at device sample rate).
        let runtime_err = self.slots[slot_idx]
            .rack_plugin_id
            .as_deref()
            .and_then(|id| self.rack_index_by_id(id))
            .map(|i| self.rack.effects()[i].error.clone())
            .filter(|e| !e.is_empty());
        if let Some(err) = runtime_err {
            draw_error_banner(ui, "Stream Build Error", None, &err, None);
            ui.add_space(6.0);
        }

        let mut dismiss_report = false;
        if let Some(report) = &self.slots[slot_idx].verify_report {
            draw_verify_report(ui, report, &mut dismiss_report);
            ui.add_space(6.0);
        }
        if dismiss_report {
            self.slots[slot_idx].verify_report = None;
        }
    }

    fn draw_controls_pane(&mut self, ui: &mut Ui, slot_idx: usize) {
        let rack_idx = self.slots[slot_idx]
            .rack_plugin_id
            .as_deref()
            .and_then(|id| self.rack_index_by_id(id));

        let Some(r_idx) = rack_idx else {
            ui.label(
                RichText::new("No compiled plug-in active for this script yet. Fix any refusal error above and apply.")
                    .weak()
                    .italics(),
            );
            return;
        };

        let mut actions = Vec::new();
        ScrollArea::vertical()
            .id_salt(("controls_scroll", self.slots[slot_idx].slot_id))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let effect = &self.rack.effects()[r_idx];
                draw_plugin_controls(ui, &effect.plugin, &effect.values, &mut actions);
            });

        for action in actions {
            match action {
                ControlAction::SetParam { param, value } => {
                    self.rack.set_value(r_idx, param, value);
                }
                ControlAction::ApplyPreset(preset) => {
                    self.rack.apply_preset(r_idx, preset);
                }
                ControlAction::ResetDefaults => {
                    self.rack.reset(r_idx);
                }
            }
        }
    }

    fn draw_editor_pane(&mut self, ui: &mut Ui, slot_idx: usize) {
        let (do_compile, do_save, do_save_as, mut do_reload, do_format) =
            self.draw_editor_toolbar(ui, slot_idx);

        if self.slots[slot_idx].disk_conflict {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("File changed on disk while you have unsaved edits.")
                        .small()
                        .color(Color32::from_rgb(245, 196, 86)),
                );
                if ui.small_button("Load Disk Version").clicked() {
                    do_reload = true;
                }
            });
        }
        ui.add_space(4.0);

        let slot_id = self.slots[slot_idx].slot_id;
        let refusal = self.slots[slot_idx].refusal.clone();
        let rack_idx = self.slots[slot_idx]
            .rack_plugin_id
            .as_deref()
            .and_then(|id| self.rack_index_by_id(id));
        let effect = rack_idx.map(|r_idx| &self.rack.effects()[r_idx]);
        let live_ctx = (self.live_probe.slot_id() == slot_id).then_some(LiveEditorContext {
            runtime: &self.live_probe,
            effect,
            playing: self.source_params.playing,
        });
        let mut inline_actions = Vec::new();
        let outcome = draw_lua_editor(
            ui,
            &mut self.slots[slot_idx].editor_source,
            refusal.as_ref(),
            slot_id,
            &mut self.editor_state,
            live_ctx.as_ref(),
            &mut inline_actions,
        );
        if let Some(r_idx) = rack_idx {
            for action in inline_actions {
                match action {
                    ControlAction::SetParam { param, value } => {
                        self.rack.set_value(r_idx, param, value);
                    }
                    ControlAction::ApplyPreset(preset) => {
                        self.rack.apply_preset(r_idx, preset);
                    }
                    ControlAction::ResetDefaults => {
                        self.rack.reset(r_idx);
                    }
                }
            }
        }
        if outcome.edited && self.auto_compile {
            let debounce = if outcome.fast_compile {
                Duration::from_millis(160)
            } else {
                Duration::from_millis(600)
            };
            self.slots[slot_idx].pending_auto_compile = Some(Instant::now() + debounce);
        }

        if do_format && self.format_slot(slot_idx) {
            self.set_toast("Formatted Lua script");
        }
        if do_compile {
            self.dispatch_compile(slot_idx, false);
        }
        if do_save {
            self.save_slot(slot_idx, false);
        }
        if do_save_as {
            self.save_slot(slot_idx, true);
        }
        if do_reload {
            self.reload_slot_from_disk(slot_idx);
        }
    }

    fn draw_editor_toolbar(
        &mut self,
        ui: &mut Ui,
        slot_idx: usize,
    ) -> (bool, bool, bool, bool, bool) {
        let mut do_compile = false;
        let mut do_save = false;
        let mut do_save_as = false;
        let mut do_reload = false;
        let mut do_format = false;

        let has_path = self.slots[slot_idx].path.is_some();
        let dirty = self.slots[slot_idx].is_dirty();

        ui.horizontal_wrapped(|ui| {
            if ui
                .button("▶ Apply")
                .on_hover_text("Validate and hot-swap Lua graph (Cmd/Ctrl+Enter)")
                .clicked()
            {
                do_compile = true;
            }
            if ui
                .selectable_label(self.auto_compile, "Live")
                .on_hover_text("Auto-compile & hot-swap shortly after edits pause")
                .clicked()
            {
                self.auto_compile = !self.auto_compile;
            }

            let save_label = if dirty { "Save •" } else { "Save" };
            let save_btn = if dirty {
                egui::Button::new(
                    RichText::new(save_label)
                        .strong()
                        .color(Color32::from_rgb(188, 246, 224)),
                )
                .fill(Color32::from_rgb(32, 82, 72))
            } else {
                egui::Button::new(save_label)
            };
            if ui
                .add_enabled(dirty || !has_path || self.format_on_save, save_btn)
                .on_hover_text("Save Lua file to disk (Cmd/Ctrl+S)")
                .clicked()
            {
                do_save = true;
            }

            if ui
                .button("Format")
                .on_hover_text("Apply opinionated Lua formatter now (Shift+Alt+F)")
                .clicked()
            {
                do_format = true;
            }

            ui.menu_button("File", |ui| {
                if ui.button("Save As…").clicked() {
                    do_save_as = true;
                    ui.close_menu();
                }
                if has_path
                    && ui
                        .button("Reload from Disk")
                        .on_hover_text("Discard unsaved edits and reload (Cmd/Ctrl+R)")
                        .clicked()
                {
                    do_reload = true;
                    ui.close_menu();
                }
                ui.separator();
                if has_path {
                    ui.checkbox(&mut self.slots[slot_idx].watch_disk, "Watch External Edits")
                        .on_hover_text("Hot-reload automatically when edited in another editor");
                }
                ui.checkbox(&mut self.format_on_save, "Format on Save")
                    .on_hover_text("Automatically format Lua whenever you save");
            })
            .response
            .on_hover_text("Save As, Reload, external file Watch, and Format on Save");

            ui.separator();
            if ui
                .selectable_label(self.editor_state.show_live_view, "Live View")
                .on_hover_text(
                    "Toggle inline live mini-scopes, modulation sparklines, controls & Inspector bar",
                )
                .clicked()
            {
                self.editor_state.show_live_view = !self.editor_state.show_live_view;
            }
            if ui
                .selectable_label(self.editor_state.show_api_ref, "API Ref")
                .on_hover_text(
                    "Toggle searchable rackkit Lua API quick-reference & snippet inserter",
                )
                .clicked()
            {
                self.editor_state.show_api_ref = !self.editor_state.show_api_ref;
            }
            ui.hyperlink_to(
                RichText::new("Guide ↗")
                    .small()
                    .color(Color32::from_rgb(138, 162, 188)),
                "https://mattijsf.github.io/rackkit/lua/primitives/",
            )
            .on_hover_text("Open full Lua DSP primitives reference in browser");

            if let Some(path) = &self.slots[slot_idx].path {
                let short = short_display_path(path);
                let full = path.display().to_string();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(short)
                                .small()
                                .monospace()
                                .color(Color32::from_rgb(112, 124, 142)),
                        )
                        .truncate(),
                    )
                    .on_hover_text(full);
                });
            }
        });
        (do_compile, do_save, do_save_as, do_reload, do_format)
    }

    fn draw_mobile_layout(&mut self, ctx: &Context) {
        self.draw_mobile_top_bar(ctx);
        self.draw_mobile_nav_bar(ctx);
        self.draw_mobile_central(ctx);
    }

    fn draw_mobile_top_bar(&mut self, ctx: &Context) {
        TopBottomPanel::top("mobile_transport_bar")
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(22, 25, 31))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(42, 47, 56))),
            )
            .show(ctx, |ui| {
                let narrow = ui.available_width() < 350.0;
                let row_h = 28.0;
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), row_h),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.spacing_mut().interact_size.y = row_h;
                        paint_brand_icon(ui, 26.0);

                        let play_label = match (self.source_params.playing, narrow) {
                            (true, true) => "⏸",
                            (true, false) => "⏸ Pause",
                            (false, true) => "▶",
                            (false, false) => "▶ Play",
                        };
                        let play_fill = if self.source_params.playing {
                            Color32::from_rgb(32, 92, 72)
                        } else {
                            Color32::from_rgb(38, 45, 56)
                        };
                        let play_w = if narrow { 36.0 } else { 70.0 };
                        if ui
                            .add(
                                egui::Button::new(RichText::new(play_label).strong())
                                    .min_size(egui::vec2(play_w, row_h))
                                    .fill(play_fill),
                            )
                            .clicked()
                        {
                            self.source_params.playing = !self.source_params.playing;
                            if self.source_params.playing {
                                if let Some(audio) = &self.audio {
                                    audio.resume_if_suspended();
                                }
                            }
                            self.sync_source_params();
                        }

                        let bypass_fill = if self.bypass {
                            Color32::from_rgb(162, 102, 28)
                        } else {
                            Color32::from_rgb(38, 45, 56)
                        };
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(if self.bypass { "DRY" } else { "WET" }).strong(),
                                )
                                .min_size(egui::vec2(46.0, row_h))
                                .fill(bypass_fill),
                            )
                            .on_hover_text("Toggle A/B dry/wet bypass")
                            .clicked()
                        {
                            self.bypass = !self.bypass;
                            self.send_audio(AudioCommand::SetBypass(self.bypass));
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            self.draw_mobile_top_right(ui);
                        });
                    },
                );
            });
    }

    fn draw_mobile_top_right(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.x = 6.0;
        if self.telemetry.non_finite_alert {
            if ui
                .add(
                    egui::Button::new(RichText::new("⚠ NaN").small().color(Color32::WHITE))
                        .min_size(egui::vec2(0.0, 26.0))
                        .fill(Color32::from_rgb(185, 42, 48)),
                )
                .clicked()
            {
                self.telemetry.clear_alerts();
            }
        } else if self.audio.is_none() {
            if ui
                .add(egui::Button::new("Retry").min_size(egui::vec2(0.0, 26.0)))
                .clicked()
            {
                self.reconnect_audio();
            }
        } else {
            let cpu = self.telemetry.cpu;
            let cpu_color = if cpu.load_pct_ema > 80.0 {
                Color32::from_rgb(242, 86, 94)
            } else if cpu.load_pct_ema > 40.0 {
                Color32::from_rgb(242, 194, 72)
            } else {
                Color32::from_rgb(122, 214, 174)
            };
            if ui
                .add(
                    egui::Label::new(
                        RichText::new(format!("{:.0}%", cpu.load_pct_ema))
                            .monospace()
                            .small()
                            .color(cpu_color),
                    )
                    .sense(egui::Sense::click()),
                )
                .on_hover_text("DSP CPU load — tap for audio settings")
                .clicked()
            {
                self.mobile_tab = MobileTab::Source;
            }
        }

        if draw_mini_stereo_meter(ui, &self.telemetry)
            .on_hover_text("Live Wet L/R meter — tap for Visuals")
            .clicked()
        {
            self.mobile_tab = MobileTab::Visuals;
        }

        if ui
            .add(egui::Button::new("⟲").min_size(egui::vec2(28.0, 28.0)))
            .on_hover_text("Reset generator / audio cursor")
            .clicked()
        {
            self.send_audio(AudioCommand::ResetGenerator);
        }
    }

    fn draw_mobile_nav_bar(&mut self, ctx: &Context) {
        let slot_dirty = self
            .selected_slot
            .and_then(|i| self.slots.get(i))
            .is_some_and(EffectSlot::is_dirty);
        let slot_err = self
            .selected_slot
            .and_then(|i| self.slots.get(i))
            .is_some_and(|s| s.refusal.is_some());
        let clipped = self.telemetry.wet_meter.clipped() || self.telemetry.non_finite_alert;

        TopBottomPanel::bottom("mobile_nav_bar")
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(19, 22, 28))
                    .inner_margin(egui::Margin::symmetric(8, 5))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(42, 47, 56))),
            )
            .show(ctx, |ui| {
                let wide_labels = ui.available_width() >= 410.0;
                let rack_lbl = if self.slots.len() > 1 && wide_labels {
                    format!("Rack ({})", self.slots.len())
                } else {
                    "Rack".to_string()
                };
                let code_lbl = if slot_dirty {
                    "Code •".to_string()
                } else {
                    "Code".to_string()
                };
                let tabs = [
                    (MobileTab::Rack, rack_lbl.as_str(), false),
                    (MobileTab::Controls, "Controls", false),
                    (MobileTab::Code, code_lbl.as_str(), slot_err),
                    (MobileTab::Visuals, "Visuals", clipped),
                    (MobileTab::Source, "Source", false),
                ];

                ui.columns(5, |cols| {
                    for (col, (tab, label, alert)) in cols.iter_mut().zip(tabs) {
                        let active = self.mobile_tab == tab;
                        let fill = if active {
                            Color32::from_rgb(24, 62, 54)
                        } else {
                            Color32::TRANSPARENT
                        };
                        let text_color = if alert {
                            Color32::from_rgb(245, 118, 118)
                        } else if active {
                            Color32::from_rgb(122, 240, 200)
                        } else {
                            Color32::from_rgb(162, 172, 188)
                        };
                        let rich = if active {
                            RichText::new(label).small().strong().color(text_color)
                        } else {
                            RichText::new(label).small().color(text_color)
                        };
                        let resp = col.add_sized(
                            egui::vec2(col.available_width(), 34.0),
                            egui::Button::new(rich)
                                .fill(fill)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(5)),
                        );
                        if active {
                            let r = resp.rect;
                            col.painter().rect_filled(
                                egui::Rect::from_min_size(
                                    egui::pos2(r.left() + 8.0, r.top()),
                                    egui::vec2((r.width() - 16.0).max(8.0), 2.0),
                                ),
                                CornerRadius::same(1),
                                Color32::from_rgb(92, 224, 184),
                            );
                        }
                        if resp.clicked() {
                            self.mobile_tab = tab;
                        }
                    }
                });
            });
    }

    fn draw_mobile_central(&mut self, ctx: &Context) {
        CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(24, 27, 34))
                    .inner_margin(egui::Margin::same(8)),
            )
            .show(ctx, |ui| {
                if let Some(err) = &self.audio_error {
                    draw_error_banner(
                        ui,
                        "Audio Output Unavailable",
                        None,
                        err,
                        Some("Tap 'Retry' in the top bar or check audio permissions."),
                    );
                    ui.add_space(6.0);
                }

                match self.mobile_tab {
                    MobileTab::Rack => self.draw_mobile_rack_tab(ui),
                    MobileTab::Controls => self.draw_mobile_controls_tab(ui),
                    MobileTab::Code => self.draw_mobile_code_tab(ui),
                    MobileTab::Visuals => self.draw_mobile_visuals_tab(ui),
                    MobileTab::Source => self.draw_mobile_source_tab(ui),
                }
            });
    }

    fn draw_mobile_empty_slot(&mut self, ui: &mut Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(32.0);
            ui.label(RichText::new("No effect selected.").weak().size(15.0));
            ui.add_space(10.0);
            if ui
                .add(
                    egui::Button::new(RichText::new("Browse Effects").strong())
                        .min_size(egui::vec2(160.0, 34.0))
                        .fill(Color32::from_rgb(32, 82, 72)),
                )
                .clicked()
            {
                self.mobile_tab = MobileTab::Rack;
            }
        });
    }

    fn draw_mobile_controls_tab(&mut self, ui: &mut Ui) {
        let Some(slot_idx) = self.selected_slot else {
            self.draw_mobile_empty_slot(ui);
            return;
        };
        self.draw_mobile_slot_header(ui, slot_idx);
        ui.add_space(6.0);
        self.draw_slot_diagnostics(ui, slot_idx, true);
        self.draw_controls_pane(ui, slot_idx);
    }

    fn draw_mobile_slot_header(&mut self, ui: &mut Ui, slot_idx: usize) {
        let mut trigger_verify = false;
        let mut toggle_effect: Option<(usize, bool)> = None;
        let mut next_selected: Option<usize> = None;

        let rack_idx = self.slots[slot_idx]
            .rack_plugin_id
            .as_deref()
            .and_then(|id| self.rack_index_by_id(id));

        ui.horizontal(|ui| {
            if let Some(r_idx) = rack_idx {
                let mut on = self.rack.effects()[r_idx].on;
                if ui.checkbox(&mut on, "").changed() {
                    toggle_effect = Some((r_idx, on));
                }
            }
            let title = rack_idx.map_or_else(
                || self.slots[slot_idx].title.clone(),
                |r| self.rack.effects()[r].plugin.info.name.clone(),
            );
            if self.slots.len() > 1 {
                let combo_w = (ui.available_width() - 108.0).clamp(110.0, 220.0);
                ComboBox::from_id_salt("mobile_slot_switcher")
                    .width(combo_w)
                    .selected_text(RichText::new(&title).strong())
                    .show_ui(ui, |ui| {
                        for (i, slot) in self.slots.iter().enumerate() {
                            if ui.selectable_label(i == slot_idx, &slot.title).clicked() {
                                next_selected = Some(i);
                            }
                        }
                    });
            } else {
                ui.add(egui::Label::new(RichText::new(&title).strong().size(16.0)).truncate());
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.slots[slot_idx].verifying {
                    ui.spinner();
                } else if ui
                    .button("✔ Verify")
                    .on_hover_text("Run multi-rate checks and 10s CPU benchmark")
                    .clicked()
                {
                    trigger_verify = true;
                }
            });
        });

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if let Some(stats) = &self.slots[slot_idx].stats {
                let (instr_label, instr_color, instr_tip) = format_instr_badge(stats);
                ui.label(
                    RichText::new(instr_label)
                        .monospace()
                        .small()
                        .color(instr_color),
                )
                .on_hover_text(instr_tip);
                let block_color = if stats.block >= 32 {
                    Color32::from_rgb(96, 220, 168)
                } else {
                    Color32::from_rgb(242, 194, 86)
                };
                ui.label(
                    RichText::new(format!("b={}", stats.block))
                        .monospace()
                        .small()
                        .color(block_color),
                );
            }
            if let Some(r_idx) = rack_idx {
                let about = &self.rack.effects()[r_idx].plugin.info.about;
                if !about.is_empty() {
                    ui.label(RichText::new(about).small().weak());
                }
            }
        });

        if let Some((r_idx, on)) = toggle_effect {
            self.rack.set_on(r_idx, on);
        }
        if let Some(idx) = next_selected {
            self.selected_slot = Some(idx);
        }
        if trigger_verify {
            self.start_verify(slot_idx);
        }
    }

    fn draw_mobile_code_tab(&mut self, ui: &mut Ui) {
        let Some(slot_idx) = self.selected_slot else {
            self.draw_mobile_empty_slot(ui);
            return;
        };
        ui.horizontal(|ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(&self.slots[slot_idx].title)
                        .strong()
                        .size(14.0),
                )
                .truncate(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.slots[slot_idx].compiling {
                    ui.spinner();
                    ui.label(RichText::new("Compiling…").small().weak());
                } else if self.slots[slot_idx].refusal.is_some() {
                    ui.label(
                        RichText::new("⚠ Refused")
                            .small()
                            .color(Color32::from_rgb(245, 118, 118)),
                    );
                } else if let Some(stats) = &self.slots[slot_idx].stats {
                    let (lbl, color, _) = format_instr_badge(stats);
                    ui.label(RichText::new(lbl).monospace().small().color(color));
                }
            });
        });
        ui.add_space(4.0);
        self.draw_slot_diagnostics(ui, slot_idx, false);
        self.draw_editor_pane(ui, slot_idx);
    }

    fn draw_mobile_rack_tab(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().interact_size.y = 30.0;
            ui.spacing_mut().button_padding = egui::vec2(10.0, 5.0);
            if ui
                .add(egui::Button::new("Open .lua…").min_size(egui::vec2(0.0, 30.0)))
                .clicked()
            {
                self.pick_and_open_lua();
            }
            #[cfg(not(target_arch = "wasm32"))]
            if ui
                .add(egui::Button::new("Folder…").min_size(egui::vec2(0.0, 30.0)))
                .clicked()
            {
                self.pick_and_open_folder();
            }
            ui.menu_button("+ New", |ui| {
                for tpl in TEMPLATES {
                    if ui.button(tpl.name).clicked() {
                        self.create_from_template(tpl, true);
                        self.mobile_tab = MobileTab::Code;
                        ui.close_menu();
                    }
                }
            });
        });

        ui.add_space(6.0);
        ScrollArea::vertical()
            .id_salt("mobile_rack_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.draw_mobile_loaded_effects(ui);
                ui.add_space(8.0);
                self.draw_mobile_library(ui);
                ui.add_space(8.0);
                self.draw_mobile_tracks(ui);
            });
    }

    fn draw_mobile_loaded_effects(&mut self, ui: &mut Ui) {
        let mut action: Option<LoadedEffectAction> = None;
        let slot_count = self.slots.len();

        draw_mobile_card(ui, |ui| {
            let heading = format!("LOADED EFFECTS ({slot_count})");
            ui.label(RichText::new(heading).small().strong().weak());
            ui.add_space(4.0);

            if self.slots.is_empty() {
                ui.label(
                    RichText::new("Pick an effect from the library below to load it.")
                        .small()
                        .weak()
                        .italics(),
                );
                return;
            }

            for (idx, slot) in self.slots.iter().enumerate() {
                let is_selected = self.selected_slot == Some(idx);
                let rack_on = slot
                    .rack_plugin_id
                    .as_deref()
                    .and_then(|id| self.rack_index_by_id(id))
                    .is_some_and(|r| self.rack.effects()[r].on);
                draw_mobile_loaded_row(
                    ui,
                    idx,
                    slot_count,
                    slot,
                    is_selected,
                    rack_on,
                    &mut action,
                );
            }
        });

        if let Some(act) = action {
            let jump_controls = matches!(act, LoadedEffectAction::Select(_));
            self.apply_loaded_effect_action(act);
            if jump_controls {
                self.mobile_tab = MobileTab::Controls;
            }
        }
    }

    fn draw_mobile_library(&mut self, ui: &mut Ui) {
        let mut clicked_entry: Option<LibraryEntry> = None;
        draw_mobile_card(ui, |ui| {
            ui.label(RichText::new("EFFECT LIBRARY").small().strong().weak());
            ui.add_space(4.0);
            if self.library.is_empty() {
                ui.label(
                    RichText::new("No bundled effects found.")
                        .small()
                        .weak()
                        .italics(),
                );
                return;
            }
            for category in ["Effects", "Test Fixtures"] {
                let entries: Vec<&LibraryEntry> = self
                    .library
                    .iter()
                    .filter(|e| e.category == category)
                    .collect();
                if entries.is_empty() {
                    continue;
                }
                egui::CollapsingHeader::new(RichText::new(category).strong())
                    .id_salt(("mobile_library_cat", category))
                    .default_open(category == "Effects")
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        for entry in entries {
                            let is_loaded = self
                                .slots
                                .iter()
                                .any(|s| s.path.as_deref() == Some(entry.path.as_path()));
                            let label = if is_loaded {
                                RichText::new(format!("• {}", entry.name))
                                    .color(Color32::from_rgb(138, 226, 198))
                            } else {
                                RichText::new(&entry.name)
                            };
                            let btn = egui::Button::new(label)
                                .min_size(egui::vec2(ui.available_width(), 30.0))
                                .fill(if is_loaded {
                                    Color32::from_rgb(24, 46, 42)
                                } else {
                                    Color32::from_rgb(29, 34, 42)
                                });
                            if ui.add(btn).clicked() {
                                clicked_entry = Some(entry.clone());
                            }
                        }
                    });
            }
        });
        if let Some(entry) = clicked_entry {
            self.open_library_entry(&entry, true);
            self.mobile_tab = MobileTab::Controls;
        }
    }

    fn draw_mobile_tracks(&mut self, ui: &mut Ui) {
        let mut action: Option<TrackSidebarAction> = None;
        draw_mobile_card(ui, |ui| {
            self.draw_audio_tracks_header(ui);
            if self.creating_track_group {
                self.draw_new_group_inline(ui);
            }
            ui.add_space(4.0);
            let groups: Vec<String> = self.track_library.groups().to_vec();
            let loaded_path = self.decoded_audio.as_ref().map(|d| d.path.as_path());
            let active_is_file = self.source_params.kind == SourceKind::AudioFile;
            if self.track_library.is_empty() {
                ui.label(
                    RichText::new("Tap + Add to import WAV, FLAC, MP3, OGG, or M4A tracks.")
                        .small()
                        .weak()
                        .italics(),
                );
                return;
            }
            for group in &groups {
                let members: Vec<usize> = self
                    .track_library
                    .tracks()
                    .iter()
                    .enumerate()
                    .filter_map(|(i, t)| (t.group.as_deref() == Some(group.as_str())).then_some(i))
                    .collect();
                draw_sidebar_track_group(
                    ui,
                    group,
                    &members,
                    self.track_library.tracks(),
                    &groups,
                    &mut self.renaming_group,
                    active_is_file,
                    loaded_path,
                    &mut action,
                );
            }
            let ungrouped: Vec<usize> = self
                .track_library
                .tracks()
                .iter()
                .enumerate()
                .filter_map(|(i, t)| t.group.is_none().then_some(i))
                .collect();
            draw_sidebar_ungrouped_tracks(
                ui,
                &ungrouped,
                self.track_library.tracks(),
                &groups,
                active_is_file,
                loaded_path,
                &mut action,
            );
        });
        if let Some(act) = action {
            self.apply_track_sidebar_action(act);
        }
    }

    fn draw_mobile_visuals_tab(&mut self, ui: &mut Ui) {
        let portrait = ui.available_width() < 600.0;
        let can_dual = portrait && ui.available_height() >= 420.0;
        let show_dual = can_dual && self.mobile_dual_analyzers;

        self.draw_analyzer_toolbar(ui, show_dual, can_dual);
        ui.add_space(4.0);
        let sr = self.active_sample_rate();

        if portrait {
            if draw_stereo_meters_horizontal(ui, &self.telemetry) {
                self.telemetry.clear_alerts();
            }
            ui.add_space(6.0);

            if show_dual {
                let half_h = ((ui.available_height() - 8.0) * 0.5).max(150.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), half_h),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        draw_view_selector_row(ui, &mut self.left_analyzer);
                        ui.add_space(3.0);
                        draw_analyzer_pane(
                            ui,
                            self.left_analyzer,
                            &self.telemetry,
                            self.scope_opts,
                            self.analyzer_opts,
                            &mut self.spectro_cache,
                            sr,
                        );
                    },
                );
                ui.add_space(6.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), ui.available_height().max(150.0)),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        draw_view_selector_row(ui, &mut self.right_analyzer);
                        ui.add_space(3.0);
                        draw_analyzer_pane(
                            ui,
                            self.right_analyzer,
                            &self.telemetry,
                            self.scope_opts,
                            self.analyzer_opts,
                            &mut self.spectro_cache,
                            sr,
                        );
                    },
                );
            } else {
                draw_view_selector_row(ui, &mut self.left_analyzer);
                ui.add_space(4.0);
                draw_analyzer_pane(
                    ui,
                    self.left_analyzer,
                    &self.telemetry,
                    self.scope_opts,
                    self.analyzer_opts,
                    &mut self.spectro_cache,
                    sr,
                );
            }
        } else {
            ui.horizontal_top(|ui| {
                if draw_stereo_meters(ui, &self.telemetry) {
                    self.telemetry.clear_alerts();
                }
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    draw_view_selector_row(ui, &mut self.left_analyzer);
                    ui.add_space(4.0);
                    draw_analyzer_pane(
                        ui,
                        self.left_analyzer,
                        &self.telemetry,
                        self.scope_opts,
                        self.analyzer_opts,
                        &mut self.spectro_cache,
                        sr,
                    );
                });
            });
        }
    }

    fn draw_mobile_source_tab(&mut self, ui: &mut Ui) {
        ScrollArea::vertical()
            .id_salt("mobile_source_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.draw_mobile_source_card(ui);
                ui.add_space(8.0);
                self.draw_mobile_output_card(ui);
                ui.add_space(8.0);
                draw_mobile_card(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new("rackkit-studio")
                                .strong()
                                .color(Color32::from_rgb(92, 224, 184)),
                        );
                        ui.hyperlink_to(
                            RichText::new("Documentation & Lua DSP Guide ↗")
                                .color(Color32::from_rgb(138, 178, 212)),
                            "https://mattijsf.github.io/rackkit/",
                        );
                    });
                });
            });
    }

    fn draw_mobile_source_card(&mut self, ui: &mut Ui) {
        let mut changed = false;
        draw_mobile_card(ui, |ui| {
            ui.label(RichText::new("SIGNAL SOURCE").small().strong().weak());
            ui.add_space(4.0);

            ui.horizontal_wrapped(|ui| {
                for kind in SourceKind::ALL {
                    let selected = self.source_params.kind == kind;
                    if ui.selectable_label(selected, kind.label()).clicked() {
                        self.source_params.kind = kind;
                        changed = true;
                        if kind == SourceKind::AudioFile
                            && self.decoded_audio.is_none()
                            && !self.decoding_audio
                        {
                            if let Some(path) = self.track_library.preferred_existing_path() {
                                self.load_saved_track(&path, self.source_params.playing);
                            } else if self.track_library.is_empty() {
                                self.pick_and_open_audio(None);
                            }
                        }
                    }
                }
            });

            if self.source_params.kind == SourceKind::Music {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    self.draw_music_controls(ui, &mut changed);
                });
                ui.label(
                    RichText::new(self.source_params.music_style.description())
                        .small()
                        .weak(),
                );
            }

            if self.source_params.kind == SourceKind::AudioFile {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    self.draw_audio_file_controls(ui, &mut changed);
                });
            }

            if self.source_params.kind != SourceKind::Silence {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("Input Level");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{:.1} dB", self.source_params.level_db))
                                .monospace()
                                .small(),
                        );
                    });
                });
                ui.spacing_mut().slider_width = (ui.available_width() - 4.0).max(80.0);
                ui.spacing_mut().interact_size.y = 26.0;
                if ui
                    .add(
                        egui::Slider::new(&mut self.source_params.level_db, -60.0..=0.0)
                            .show_value(false),
                    )
                    .changed()
                {
                    changed = true;
                }
            }

            self.draw_mobile_source_extras(ui, &mut changed);
        });

        if changed {
            self.sync_source_params();
        }
    }

    fn draw_mobile_source_extras(&mut self, ui: &mut Ui, changed: &mut bool) {
        if self.source_params.kind.uses_frequency() {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Frequency");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{:.0} Hz", self.source_params.freq_hz))
                            .monospace()
                            .small(),
                    );
                });
            });
            ui.spacing_mut().slider_width = (ui.available_width() - 4.0).max(80.0);
            ui.spacing_mut().interact_size.y = 26.0;
            if ui
                .add(
                    egui::Slider::new(&mut self.source_params.freq_hz, 20.0..=20_000.0)
                        .logarithmic(true)
                        .show_value(false),
                )
                .changed()
            {
                *changed = true;
            }
            ui.horizontal_wrapped(|ui| {
                for (hz, text) in [
                    (100.0, "100 Hz"),
                    (440.0, "440 Hz"),
                    (1000.0, "1 kHz"),
                    (8000.0, "8 kHz"),
                ] {
                    if ui.button(text).clicked() {
                        self.source_params.freq_hz = hz;
                        *changed = true;
                    }
                }
            });
        }

        if self.source_params.kind == SourceKind::LogSweep {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Sweep Period");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{:.1} s", self.source_params.sweep_seconds))
                            .monospace()
                            .small(),
                    );
                });
            });
            ui.spacing_mut().slider_width = (ui.available_width() - 4.0).max(80.0);
            if ui
                .add(
                    egui::Slider::new(&mut self.source_params.sweep_seconds, 1.0..=16.0)
                        .show_value(false),
                )
                .changed()
            {
                *changed = true;
            }
        }

        if self.source_params.kind == SourceKind::Impulse {
            ui.add_space(6.0);
            if ui
                .add(
                    egui::Button::new(RichText::new("⚡ Fire Single Impulse").strong())
                        .min_size(egui::vec2(ui.available_width(), 32.0)),
                )
                .clicked()
            {
                if let Some(audio) = &self.audio {
                    audio.resume_if_suspended();
                }
                self.impulse_animate_until = Some(Instant::now() + Duration::from_secs(6));
                self.send_audio(AudioCommand::TriggerImpulse);
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("Repeat Interval");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{:.2} s", self.source_params.impulse_seconds))
                            .monospace()
                            .small(),
                    );
                });
            });
            ui.spacing_mut().slider_width = (ui.available_width() - 4.0).max(80.0);
            if ui
                .add(
                    egui::Slider::new(&mut self.source_params.impulse_seconds, 0.25..=6.0)
                        .show_value(false),
                )
                .changed()
            {
                *changed = true;
            }
        }

        if self.source_params.kind.uses_channel_mode() {
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Channels:").small().weak());
                for mode in ChannelMode::ALL {
                    if ui
                        .selectable_label(self.source_params.channel_mode == mode, mode.label())
                        .clicked()
                    {
                        self.source_params.channel_mode = mode;
                        *changed = true;
                    }
                }
            });
        }
    }

    fn draw_mobile_output_card(&mut self, ui: &mut Ui) {
        draw_mobile_card(ui, |ui| {
            ui.label(
                RichText::new("OUTPUT & AUDIO ENGINE")
                    .small()
                    .strong()
                    .weak(),
            );
            ui.add_space(4.0);

            ui.horizontal(|ui| {
                ui.label("Master Trim");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{:+.1} dB", self.master_db))
                            .monospace()
                            .small(),
                    );
                });
            });
            let mut master = self.master_db;
            ui.spacing_mut().slider_width = (ui.available_width() - 4.0).max(80.0);
            ui.spacing_mut().interact_size.y = 26.0;
            if ui
                .add(egui::Slider::new(&mut master, -36.0..=6.0).show_value(false))
                .changed()
            {
                self.master_db = master;
                self.send_audio(AudioCommand::SetMasterDb(master));
            }

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .checkbox(&mut self.safety_limiter, "Safety Limiter (-0.7 dBFS)")
                    .changed()
                {
                    self.send_audio(AudioCommand::SetSafetyLimiter(self.safety_limiter));
                }
                if ui.button("⟲ Reset Signal").clicked() {
                    self.send_audio(AudioCommand::ResetGenerator);
                }
            });

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                self.draw_device_and_cpu_controls(ui);
            });
        });
    }

    fn draw_floating_toast(&self, ctx: &Context) {
        let Some((msg, when)) = &self.status_toast else {
            return;
        };
        let elapsed = when.elapsed().as_secs_f32();
        if elapsed >= 3.5 {
            return;
        }
        let alpha = if elapsed > 2.7 {
            ((3.5 - elapsed) / 0.8).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let a = (alpha * 240.0) as u8;
        let screen = ctx.screen_rect();
        let (anchor, offset) = if self.compact_layout {
            (
                egui::Align2::CENTER_TOP,
                egui::vec2(0.0, screen.top() + 50.0),
            )
        } else {
            (
                egui::Align2::RIGHT_TOP,
                egui::vec2(-16.0, (screen.top() + 86.0).min(110.0)),
            )
        };
        egui::Area::new(egui::Id::new("studio_floating_toast"))
            .order(egui::Order::Tooltip)
            .interactable(false)
            .anchor(anchor, offset)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(24, 42, 46, a))
                    .stroke(Stroke::new(
                        1.0_f32,
                        Color32::from_rgba_unmultiplied(84, 212, 178, a),
                    ))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(egui::Margin::symmetric(10, 5))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(msg)
                                .small()
                                .color(Color32::from_rgba_unmultiplied(212, 246, 236, a)),
                        );
                    });
            });
    }
}

fn paint_brand_icon(ui: &mut Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let p = ui.painter_at(rect);
    let s = size / 18.0;
    let pt = |x: f32, y: f32| egui::pos2(rect.left() + x * s, rect.top() + y * s);

    // Mini rack chassis matching assets/icon.svg
    p.rect_filled(
        rect,
        CornerRadius::same((4.0 * s).round() as u8),
        Color32::from_rgb(24, 31, 41),
    );
    p.rect_stroke(
        rect,
        CornerRadius::same((4.0 * s).round() as u8),
        Stroke::new(1.0_f32, Color32::from_rgb(56, 72, 92)),
        egui::StrokeKind::Inside,
    );
    // Upper waveform bay
    let bay = egui::Rect::from_min_max(pt(2.5, 2.5), pt(15.5, 9.8));
    p.rect_filled(bay, CornerRadius::same(2), Color32::from_rgb(12, 16, 22));
    p.add(egui::Shape::line(
        vec![
            pt(3.6, 6.2),
            pt(5.8, 3.6),
            pt(9.0, 8.6),
            pt(12.2, 4.2),
            pt(14.4, 6.2),
        ],
        Stroke::new((1.5 * s).max(1.2), Color32::from_rgb(92, 224, 184)),
    ));
    // Lower knobs + amber/teal LED bar
    p.circle_filled(pt(5.2, 13.4), 1.8 * s, Color32::from_rgb(52, 68, 86));
    p.circle_filled(pt(5.2, 13.4), 0.7 * s, Color32::from_rgb(92, 224, 184));
    p.circle_filled(pt(9.8, 13.4), 1.8 * s, Color32::from_rgb(52, 68, 86));
    p.circle_filled(pt(9.8, 13.4), 0.7 * s, Color32::from_rgb(92, 224, 184));
    p.line_segment(
        [pt(13.0, 12.1), pt(15.2, 12.1)],
        Stroke::new((1.2 * s).max(1.0), Color32::from_rgb(242, 194, 72)),
    );
    p.line_segment(
        [pt(13.0, 14.3), pt(15.2, 14.3)],
        Stroke::new((1.2 * s).max(1.0), Color32::from_rgb(92, 224, 184)),
    );
}

fn short_display_path(path: &Path) -> String {
    let comps: Vec<String> = path
        .components()
        .rev()
        .take(2)
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    if comps.len() == 2 {
        format!("{}/{}", comps[1], comps[0])
    } else if comps.len() == 1 {
        comps[0].clone()
    } else {
        path.display().to_string()
    }
}

impl eframe::App for StudioApp {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.snapshot_persisted_state().save_to_storage(storage);
    }

    fn auto_save_interval(&self) -> Duration {
        #[cfg(target_arch = "wasm32")]
        {
            // localStorage writes are synchronous on the main thread; 30s avoids periodic
            // audio crackles on mobile browsers (eframe also flushes on pagehide).
            Duration::from_secs(30)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            Duration::from_secs(3)
        }
    }

    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        #[cfg(target_arch = "wasm32")]
        let (perf_started, prev_frames, prev_rev) = (
            Instant::now(),
            self.telemetry.total_frames_received,
            self.telemetry.spectro_revision,
        );

        self.compact_layout = is_compact_layout(ctx);
        self.poll_background();
        self.handle_shortcuts_and_drops(ctx);

        if self.compact_layout {
            self.draw_mobile_layout(ctx);
        } else {
            self.draw_top_bars(ctx);
            self.draw_sidebar(ctx);
            self.draw_bottom_visualizers(ctx);
            self.draw_center_workspace(ctx);
        }
        self.draw_floating_toast(ctx);

        #[cfg(target_arch = "wasm32")]
        {
            let update_ms = perf_started.elapsed().as_secs_f32() * 1000.0;
            let frames_delta = self
                .telemetry
                .total_frames_received
                .saturating_sub(prev_frames);
            let blocks_drained = frames_delta / crate::telemetry::TELEMETRY_FRAMES as u64;
            let hist_added = self.telemetry.spectro_revision.saturating_sub(prev_rev);
            web_picker::rackkit_perf_frame(update_ms, blocks_drained as u32, hist_added as u32);
        }

        // Adaptive repaint cadence:
        // - VSync-locked (`request_repaint()`) on hardware GPU while playing/animating so
        //   60/120/165 Hz displays never suffer `setTimeout(16ms)` frame-skipping jitter.
        // - 30 fps cap on VMware/software GL to avoid saturating software rasterization.
        // - 4 Hz when paused & idle so external file watching still triggers with ~0% idle CPU.
        let animating = self.source_params.playing
            || self.telemetry.has_active_visuals()
            || self.decoding_audio
            || self
                .slots
                .iter()
                .any(|s| s.compiling || s.verifying || s.pending_auto_compile.is_some())
            || self
                .status_toast
                .as_ref()
                .is_some_and(|(_, t)| t.elapsed() < Duration::from_secs(4))
            || self
                .impulse_animate_until
                .is_some_and(|until| Instant::now() < until);
        if animating {
            if self.software_gl {
                ctx.request_repaint_after(Duration::from_millis(33));
            } else {
                ctx.request_repaint();
            }
        } else {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }
}

fn detect_virtual_or_software_gpu() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        // Cap mobile browsers to ~30 fps so 90/120 Hz WebGL2 repaints don't starve Web Audio.
        web_picker::rackkit_is_mobile()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let env_sw = std::env::var("LIBGL_ALWAYS_SOFTWARE")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        env_sw || is_linux_virtual_gpu()
    }
}

#[cfg(target_arch = "wasm32")]
mod web_picker {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        pub(super) fn rackkit_pick_files(
            accept: &str,
            multiple: bool,
            directory: bool,
            kind: &str,
            group: &str,
        );
        pub(super) fn rackkit_take_picked_meta() -> String;
        pub(super) fn rackkit_take_picked_bytes() -> Vec<u8>;
        pub(super) fn rackkit_decode_audio(
            path_key: &str,
            name: &str,
            bytes: &[u8],
            target_sample_rate: u32,
        );
        pub(super) fn rackkit_take_decoded_meta() -> String;
        pub(super) fn rackkit_take_decoded_pcm() -> Vec<f32>;
        pub(super) fn rackkit_perf_frame(update_ms: f32, blocks_drained: u32, history_added: u32);
        pub(super) fn rackkit_is_mobile() -> bool;
    }
}

#[cfg(target_arch = "wasm32")]
fn trigger_browser_download(filename: &str, contents: &str) {
    use wasm_bindgen::JsCast as _;

    let Some(window) = web_sys::window() else {
        return;
    };
    let Some(document) = window.document() else {
        return;
    };
    let parts = js_sys::Array::of1(&wasm_bindgen::JsValue::from_str(contents));
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type("text/plain;charset=utf-8");
    let Ok(blob) = web_sys::Blob::new_with_str_sequence_and_options(&parts, &opts) else {
        return;
    };
    let Ok(url) = web_sys::Url::create_object_url_with_blob(&blob) else {
        return;
    };
    if let Ok(elem) = document.create_element("a") {
        if let Ok(anchor) = elem.dyn_into::<web_sys::HtmlAnchorElement>() {
            anchor.set_href(&url);
            anchor.set_download(filename);
            anchor.click();
        }
    }
    let _ = web_sys::Url::revoke_object_url(&url);
}

#[cfg(target_os = "linux")]
fn is_linux_virtual_gpu() -> bool {
    std::fs::read_to_string("/sys/class/drm/card0/device/vendor").is_ok_and(|vendor| {
        matches!(
            vendor.trim().to_ascii_lowercase().as_str(),
            "0x15ad" | "0x1af4" | "0x1234" | "0x80ee"
        )
    })
}

#[cfg(all(not(target_os = "linux"), not(target_arch = "wasm32")))]
fn is_linux_virtual_gpu() -> bool {
    false
}

fn draw_error_banner(
    ui: &mut Ui,
    stage: &str,
    line: Option<usize>,
    message: &str,
    note: Option<&str>,
) {
    Frame::new()
        .fill(Color32::from_rgb(56, 22, 26))
        .stroke(Stroke::new(1.2_f32, Color32::from_rgb(218, 76, 84)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let heading = match line {
                    Some(l) => format!("Script Refused · {stage} · Line {l}"),
                    None => format!("Script Refused · {stage}"),
                };
                ui.label(
                    RichText::new(heading)
                        .strong()
                        .color(Color32::from_rgb(255, 138, 144)),
                );
            });
            ui.add_space(3.0);
            ui.label(
                RichText::new(message)
                    .monospace()
                    .color(Color32::from_rgb(252, 224, 226)),
            );
            if let Some(extra) = note {
                ui.add_space(2.0);
                ui.label(RichText::new(extra).small().weak());
            }
        });
}

fn draw_verify_report(ui: &mut Ui, report: &VerifyReport, dismiss: &mut bool) {
    Frame::new()
        .fill(Color32::from_rgb(24, 34, 38))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(62, 128, 138)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Verification Report · {}", report.plugin_name))
                        .strong()
                        .color(Color32::from_rgb(112, 224, 210)),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Dismiss").clicked() {
                        *dismiss = true;
                    }
                });
            });

            if let Some(err) = &report.error {
                ui.label(RichText::new(err).color(Color32::from_rgb(245, 118, 118)));
                return;
            }

            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                for check in &report.formats {
                    let ch = if check.channels == 1 {
                        "mono"
                    } else {
                        "stereo"
                    };
                    match &check.result {
                        Ok((instrs, block)) => {
                            ui.label(
                                RichText::new(format!(
                                    "✔ {}k {ch} ({instrs}i/b{block})",
                                    check.sample_rate as f32 / 1000.0
                                ))
                                .monospace()
                                .small()
                                .color(Color32::from_rgb(108, 224, 168)),
                            );
                        }
                        Err(err) => {
                            ui.label(
                                RichText::new(format!(
                                    "× {}k {ch}",
                                    check.sample_rate as f32 / 1000.0
                                ))
                                .monospace()
                                .small()
                                .color(Color32::from_rgb(245, 108, 108)),
                            )
                            .on_hover_text(err);
                        }
                    }
                }
            });

            ui.add_space(3.0);
            ui.horizontal_wrapped(|ui| {
                let (bench_prefix, bench_color) = if report.core_pct > 25.0 {
                    ("⚠ ", Color32::from_rgb(245, 118, 118))
                } else if report.core_pct > 8.0 {
                    ("⚠ ", Color32::from_rgb(245, 192, 86))
                } else {
                    ("", Color32::from_rgb(180, 224, 206))
                };
                ui.label(
                    RichText::new(format!(
                        "{bench_prefix}10s Bench (44.1k stereo): {:.2}% of 1 core ({:.0}× realtime)",
                        report.core_pct, report.realtime_x
                    ))
                    .monospace()
                    .small()
                    .color(bench_color),
                );
                ui.separator();
                ui.label(
                    RichText::new(format!(
                        "Peak {:+.1} dBFS  |  DC {:+.4}  |  NaN/Inf: {}",
                        report.peak_db, report.dc_offset, report.non_finite
                    ))
                    .monospace()
                    .small()
                    .color(if report.non_finite > 0 {
                        Color32::from_rgb(245, 108, 108)
                    } else {
                        Color32::from_rgb(206, 216, 228)
                    }),
                );
                ui.separator();
                let exact_text = if report.block_exact {
                    RichText::new("✔ Block==Frame bit-exact")
                        .monospace()
                        .small()
                        .color(Color32::from_rgb(108, 224, 168))
                } else {
                    RichText::new("× Block!=Frame mismatch")
                        .monospace()
                        .small()
                        .color(Color32::from_rgb(245, 108, 108))
                };
                ui.label(exact_text);
            });

            if !report.platforms.is_empty() {
                ui.add_space(5.0);
                draw_platform_budget_row(ui, &report.platforms);
            }
        });
}

fn draw_platform_budget_row(ui: &mut Ui, platforms: &[crate::loader::PlatformEstimate]) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let caption = if cfg!(debug_assertions) {
            "Device Budget (ballpark, debug build):"
        } else {
            "Device Budget (ballpark, ±2×):"
        };
        ui.label(RichText::new(caption).small().weak());

        for p in platforms {
            let (bg, border, text_color, verdict) = if p.est_pct >= 80.0 {
                (
                    Color32::from_rgb(66, 26, 30),
                    Color32::from_rgb(184, 68, 76),
                    Color32::from_rgb(252, 146, 150),
                    "over budget",
                )
            } else if p.est_pct > p.budget_pct {
                (
                    Color32::from_rgb(62, 42, 24),
                    Color32::from_rgb(176, 114, 54),
                    Color32::from_rgb(248, 178, 108),
                    "heavy",
                )
            } else if p.est_pct > p.budget_pct * 0.6 {
                (
                    Color32::from_rgb(56, 48, 22),
                    Color32::from_rgb(154, 130, 56),
                    Color32::from_rgb(242, 212, 114),
                    "moderate",
                )
            } else {
                (
                    Color32::from_rgb(22, 48, 42),
                    Color32::from_rgb(52, 124, 104),
                    Color32::from_rgb(134, 232, 194),
                    "comfortable",
                )
            };

            let pct_str = if p.est_pct >= 100.0 {
                ">100%".to_string()
            } else if p.est_pct >= 10.0 {
                format!("~{:.0}%", p.est_pct)
            } else {
                format!("~{:.1}%", p.est_pct)
            };
            let pill = Frame::new()
                .fill(bg)
                .stroke(Stroke::new(1.0_f32, border))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(egui::Margin::symmetric(6, 2))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!("{} {pct_str}", p.name))
                            .monospace()
                            .small()
                            .color(text_color),
                    );
                });
            pill.response.on_hover_text(format!(
                "{} — {verdict} (est. {:.1}% of 1 core @ 44.1 kHz stereo; 96 kHz ≈ {:.1}%)\n\n{}\n\nRough ballpark scaled from this machine (±2× depending on SoC, clock state & active Rack chain).",
                p.name,
                p.est_pct,
                p.est_pct * (96_000.0 / 44_100.0),
                p.note,
            ));
        }
    });
}

fn draw_view_selector_row(ui: &mut Ui, selected: &mut AnalyzerView) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for view in AnalyzerView::ALL {
            let active = *selected == view;
            let text = if active {
                RichText::new(view.label()).small().strong()
            } else {
                RichText::new(view.label()).small()
            };
            if ui
                .selectable_label(active, text)
                .on_hover_text(view.tooltip())
                .clicked()
            {
                *selected = view;
            }
        }
    });
}

enum LoadedEffectAction {
    Select(usize),
    Remove(usize),
    ToggleRack { id: String, on: bool },
    StartDrag(usize),
    Reorder { from: usize, to: usize },
}

fn draw_mobile_card(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(Color32::from_rgb(20, 23, 29))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(44, 50, 60)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add_contents(ui);
        });
}

#[allow(clippy::too_many_arguments)]
fn draw_mobile_loaded_row(
    ui: &mut Ui,
    idx: usize,
    slot_count: usize,
    slot: &EffectSlot,
    is_selected: bool,
    rack_on: bool,
    action: &mut Option<LoadedEffectAction>,
) {
    let has_err = slot.refusal.is_some();
    let row_h = 32.0;
    let controls_w = if slot_count > 1 { 98.0 } else { 36.0 };

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let mut on = rack_on;
        let enabled = slot.rack_plugin_id.is_some();
        let cb = ui.add_enabled(enabled, egui::Checkbox::without_text(&mut on));
        if cb.changed() {
            if let Some(id) = &slot.rack_plugin_id {
                *action = Some(LoadedEffectAction::ToggleRack { id: id.clone(), on });
            }
        }

        let label_w = (ui.available_width() - controls_w).max(60.0);
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(label_w, row_h), egui::Sense::click());
        if is_selected {
            ui.painter()
                .rect_filled(rect, 4.0, Color32::from_rgb(22, 56, 50));
            let bar = egui::Rect::from_min_size(rect.min, egui::vec2(3.0, rect.height()));
            ui.painter()
                .rect_filled(bar, 1.5, Color32::from_rgb(76, 214, 174));
        } else {
            ui.painter()
                .rect_filled(rect, 4.0, Color32::from_rgb(29, 34, 42));
        }

        let mut label = slot.title.clone();
        if slot.is_dirty() {
            label.push_str(" •");
        }
        let (display, text_color) = if has_err {
            (format!("⚠ {label}"), Color32::from_rgb(245, 118, 118))
        } else if rack_on {
            (label, Color32::from_rgb(116, 236, 194))
        } else {
            (label, Color32::from_rgb(208, 216, 228))
        };

        let mut job = egui::text::LayoutJob::single_section(
            display,
            egui::TextFormat {
                font_id: egui::FontId::proportional(13.0),
                color: text_color,
                ..Default::default()
            },
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width((label_w - 16.0).max(20.0));
        let galley = ui.fonts(|f| f.layout_job(job));
        let text_pos = egui::pos2(rect.min.x + 10.0, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(text_pos, galley, text_color);

        if resp.clicked() {
            *action = Some(LoadedEffectAction::Select(idx));
        }

        if slot_count > 1 {
            if ui
                .add_enabled(
                    idx > 0,
                    egui::Button::new(RichText::new("▲").small()).min_size(egui::vec2(24.0, 26.0)),
                )
                .on_hover_text("Move effect earlier in chain")
                .clicked()
            {
                *action = Some(LoadedEffectAction::Reorder {
                    from: idx,
                    to: idx - 1,
                });
            }
            if ui
                .add_enabled(
                    idx + 1 < slot_count,
                    egui::Button::new(RichText::new("▼").small()).min_size(egui::vec2(24.0, 26.0)),
                )
                .on_hover_text("Move effect later in chain")
                .clicked()
            {
                *action = Some(LoadedEffectAction::Reorder {
                    from: idx,
                    to: idx + 1,
                });
            }
        }

        if slot.compiling {
            ui.spinner();
        } else if ui
            .add(egui::Button::new(RichText::new("×").weak()).min_size(egui::vec2(24.0, 26.0)))
            .clicked()
        {
            *action = Some(LoadedEffectAction::Remove(idx));
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_loaded_effect_row(
    ui: &mut Ui,
    idx: usize,
    slot_count: usize,
    slot: &EffectSlot,
    is_selected: bool,
    is_dragged: bool,
    rack_on: bool,
    action: &mut Option<LoadedEffectAction>,
) -> egui::Rect {
    let has_err = slot.refusal.is_some();
    let row_h = 24.0;
    let can_reorder = slot_count > 1;

    let inner = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;

        draw_effect_drag_grip(ui, idx, row_h, can_reorder, is_dragged, action);

        // On/off power switch
        let mut on = rack_on;
        let enabled = slot.rack_plugin_id.is_some();
        let cb = ui.add_enabled(enabled, egui::Checkbox::without_text(&mut on));
        if cb.changed() {
            if let Some(id) = &slot.rack_plugin_id {
                *action = Some(LoadedEffectAction::ToggleRack { id: id.clone(), on });
            }
        }
        cb.on_hover_text("Enable / bypass this effect in the Rack");

        // Left-aligned selectable & draggable effect label
        let label_w = (ui.available_width() - 24.0).max(60.0);
        let (rect, resp) =
            ui.allocate_exact_size(egui::vec2(label_w, row_h), egui::Sense::click_and_drag());

        if is_dragged {
            ui.painter()
                .rect_filled(rect, 4.0, Color32::from_rgb(26, 32, 40));
        } else if is_selected {
            ui.painter()
                .rect_filled(rect, 4.0, Color32::from_rgb(22, 56, 50));
            let bar = egui::Rect::from_min_size(rect.min, egui::vec2(2.5, rect.height()));
            ui.painter()
                .rect_filled(bar, 1.5, Color32::from_rgb(76, 214, 174));
        } else if resp.hovered() {
            ui.painter()
                .rect_filled(rect, 4.0, Color32::from_rgb(33, 38, 47));
        }

        let mut label = slot.title.clone();
        if slot.is_dirty() {
            label.push_str(" •");
        }
        let (display, text_color) = if is_dragged {
            (label, Color32::from_rgb(112, 122, 136))
        } else if has_err {
            (format!("⚠ {label}"), Color32::from_rgb(245, 118, 118))
        } else if rack_on {
            (label, Color32::from_rgb(116, 236, 194))
        } else if is_selected {
            (label, Color32::from_rgb(232, 238, 246))
        } else {
            (label, Color32::from_rgb(186, 194, 206))
        };

        let mut job = egui::text::LayoutJob::single_section(
            display,
            egui::TextFormat {
                font_id: egui::FontId::proportional(12.5),
                color: text_color,
                ..Default::default()
            },
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width((label_w - 14.0).max(20.0));
        let galley = ui.fonts(|f| f.layout_job(job));
        let text_pos = egui::pos2(rect.min.x + 8.0, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(text_pos, galley, text_color);

        if resp.clicked() {
            *action = Some(LoadedEffectAction::Select(idx));
        }
        if can_reorder && resp.drag_started() {
            *action = Some(LoadedEffectAction::StartDrag(idx));
        }
        resp.context_menu(|ui| {
            draw_effect_context_menu(
                ui,
                idx,
                slot_count,
                slot.rack_plugin_id.as_deref(),
                rack_on,
                action,
            );
        });

        if slot.compiling {
            ui.spinner();
        } else {
            ui.scope(|ui| {
                ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                ui.visuals_mut().widgets.inactive.bg_fill = Color32::TRANSPARENT;
                ui.spacing_mut().button_padding = egui::vec2(4.0, 1.0);
                if ui
                    .button(RichText::new("×").small().weak())
                    .on_hover_text("Remove effect")
                    .clicked()
                {
                    *action = Some(LoadedEffectAction::Remove(idx));
                }
            });
        }
    });
    inner.response.rect
}

fn draw_effect_drag_grip(
    ui: &mut Ui,
    idx: usize,
    row_h: f32,
    can_reorder: bool,
    is_dragged: bool,
    action: &mut Option<LoadedEffectAction>,
) {
    let (grip_rect, grip_resp) =
        ui.allocate_exact_size(egui::vec2(10.0, row_h), egui::Sense::drag());
    let grip_color = if is_dragged || (can_reorder && grip_resp.hovered()) {
        Color32::from_rgb(132, 232, 198)
    } else if can_reorder {
        Color32::from_rgb(86, 94, 110)
    } else {
        Color32::from_rgb(52, 58, 68)
    };
    let cx = grip_rect.center().x;
    let cy = grip_rect.center().y;
    for dx in [-2.0_f32, 2.0] {
        for dy in [-4.0_f32, 0.0, 4.0] {
            ui.painter()
                .circle_filled(egui::pos2(cx + dx, cy + dy), 1.0, grip_color);
        }
    }
    if can_reorder {
        if grip_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        if grip_resp.drag_started() {
            *action = Some(LoadedEffectAction::StartDrag(idx));
        }
        grip_resp.on_hover_text("Drag to reorder effect in chain");
    }
}

fn draw_effect_context_menu(
    ui: &mut Ui,
    idx: usize,
    slot_count: usize,
    plugin_id: Option<&str>,
    rack_on: bool,
    action: &mut Option<LoadedEffectAction>,
) {
    if idx > 0 && ui.button("Move Up").clicked() {
        *action = Some(LoadedEffectAction::Reorder {
            from: idx,
            to: idx - 1,
        });
        ui.close_menu();
    }
    if idx + 1 < slot_count && ui.button("Move Down").clicked() {
        *action = Some(LoadedEffectAction::Reorder {
            from: idx,
            to: idx + 1,
        });
        ui.close_menu();
    }
    if let Some(id) = plugin_id {
        let lbl = if rack_on { "Bypass" } else { "Enable" };
        if ui.button(lbl).clicked() {
            *action = Some(LoadedEffectAction::ToggleRack {
                id: id.to_string(),
                on: !rack_on,
            });
            ui.close_menu();
        }
    }
    ui.separator();
    if ui
        .button(RichText::new("Remove").color(Color32::from_rgb(242, 118, 118)))
        .clicked()
    {
        *action = Some(LoadedEffectAction::Remove(idx));
        ui.close_menu();
    }
}

fn remap_index_after_move(index: usize, from: usize, to: usize) -> usize {
    if index == from {
        to
    } else if from < index && index <= to {
        index - 1
    } else if to <= index && index < from {
        index + 1
    } else {
        index
    }
}

enum TrackSidebarAction {
    Load(PathBuf),
    RemoveTrack(usize),
    MoveTrack { idx: usize, group: Option<String> },
    AddFilesToGroup(String),
    StartRenameGroup(String),
    CommitRenameGroup { old: String, new_name: String },
    CancelRenameGroup,
    Ungroup(String),
    DeleteGroup(String),
}

fn draw_combo_track_item(
    ui: &mut Ui,
    track: &crate::tracks::SavedTrack,
    active_path: Option<&Path>,
    pick_track: &mut Option<PathBuf>,
) {
    let is_active = active_path == Some(track.path.as_path());
    let meta = track.metadata_label();
    let label = if !track.exists {
        RichText::new(format!("⚠ {} (missing)", track.name)).color(Color32::from_rgb(242, 118, 118))
    } else if meta.is_empty() {
        RichText::new(&track.name)
    } else {
        RichText::new(format!("{}  ({meta})", track.name))
    };
    if ui
        .selectable_label(is_active, label)
        .on_hover_text(track.path.display().to_string())
        .clicked()
    {
        *pick_track = Some(track.path.clone());
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_sidebar_track_group(
    ui: &mut Ui,
    group: &str,
    member_indices: &[usize],
    tracks: &[crate::tracks::SavedTrack],
    all_groups: &[String],
    renaming: &mut Option<(String, String)>,
    active_is_file: bool,
    loaded_path: Option<&Path>,
    action: &mut Option<TrackSidebarAction>,
) {
    let id = egui::Id::new(("rackkit_audio_group", group));
    let state =
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true);
    let is_renaming = renaming.as_ref().is_some_and(|(old, _)| old == group);

    state
        .show_header(ui, |ui| {
            if is_renaming {
                if let Some((_, draft)) = renaming.as_mut() {
                    let width = (ui.available_width() - 52.0).max(50.0);
                    let resp = ui.add(egui::TextEdit::singleline(draft).desired_width(width));
                    let commit_enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    let cancel_esc = ui.input(|i| i.key_pressed(Key::Escape));
                    if commit_enter || ui.small_button("✔").on_hover_text("Save name").clicked() {
                        *action = Some(TrackSidebarAction::CommitRenameGroup {
                            old: group.to_string(),
                            new_name: draft.clone(),
                        });
                    } else if cancel_esc || ui.small_button("×").on_hover_text("Cancel").clicked()
                    {
                        *action = Some(TrackSidebarAction::CancelRenameGroup);
                    }
                }
                return;
            }

            ui.label(
                RichText::new(group)
                    .small()
                    .strong()
                    .color(Color32::from_rgb(218, 224, 234)),
            );
            ui.label(
                RichText::new(format!("({})", member_indices.len()))
                    .small()
                    .weak(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(4.0);
                ui.scope(|ui| {
                    ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                    ui.visuals_mut().widgets.inactive.bg_fill = Color32::TRANSPARENT;
                    ui.spacing_mut().button_padding = egui::vec2(4.0, 1.0);
                    ui.menu_button(RichText::new("☰").small().weak(), |ui| {
                        if ui.button("+ Add Files…").clicked() {
                            *action = Some(TrackSidebarAction::AddFilesToGroup(group.to_string()));
                            ui.close_menu();
                        }
                        if ui.button("Rename…").clicked() {
                            *action = Some(TrackSidebarAction::StartRenameGroup(group.to_string()));
                            ui.close_menu();
                        }
                        if ui
                            .button("Ungroup (keep tracks)")
                            .on_hover_text("Move tracks out of this group and delete the group")
                            .clicked()
                        {
                            *action = Some(TrackSidebarAction::Ungroup(group.to_string()));
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui
                            .button(
                                RichText::new("Delete Group & Tracks")
                                    .color(Color32::from_rgb(242, 118, 118)),
                            )
                            .clicked()
                        {
                            *action = Some(TrackSidebarAction::DeleteGroup(group.to_string()));
                            ui.close_menu();
                        }
                    })
                    .response
                    .on_hover_text("Group actions");
                });
            });
        })
        .body(|ui| {
            if member_indices.is_empty() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Empty").small().weak().italics());
                    if ui
                        .small_button("+ Add Files…")
                        .on_hover_text(format!("Add audio files to \"{group}\""))
                        .clicked()
                    {
                        *action = Some(TrackSidebarAction::AddFilesToGroup(group.to_string()));
                    }
                });
            } else {
                for &idx in member_indices {
                    draw_sidebar_track_row(
                        ui,
                        idx,
                        &tracks[idx],
                        all_groups,
                        active_is_file,
                        loaded_path,
                        action,
                    );
                }
            }
        });
}

fn draw_sidebar_ungrouped_tracks(
    ui: &mut Ui,
    ungrouped: &[usize],
    tracks: &[crate::tracks::SavedTrack],
    all_groups: &[String],
    active_is_file: bool,
    loaded_path: Option<&Path>,
    action: &mut Option<TrackSidebarAction>,
) {
    if ungrouped.is_empty() {
        return;
    }
    if all_groups.is_empty() {
        for &idx in ungrouped {
            draw_sidebar_track_row(
                ui,
                idx,
                &tracks[idx],
                all_groups,
                active_is_file,
                loaded_path,
                action,
            );
        }
        return;
    }
    let id = egui::Id::new("rackkit_audio_group_ungrouped");
    let state =
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true);
    state
        .show_header(ui, |ui| {
            ui.label(
                RichText::new(format!("Ungrouped ({})", ungrouped.len()))
                    .small()
                    .weak(),
            );
        })
        .body(|ui| {
            for &idx in ungrouped {
                draw_sidebar_track_row(
                    ui,
                    idx,
                    &tracks[idx],
                    all_groups,
                    active_is_file,
                    loaded_path,
                    action,
                );
            }
        });
}

fn draw_sidebar_track_row(
    ui: &mut Ui,
    idx: usize,
    track: &crate::tracks::SavedTrack,
    all_groups: &[String],
    active_is_file: bool,
    loaded_path: Option<&Path>,
    action: &mut Option<TrackSidebarAction>,
) {
    let is_selected = active_is_file && loaded_path == Some(track.path.as_path());
    let tooltip = track_row_tooltip(track);
    let row_h = 22.0;
    let menu_w = 24.0;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let label_w = (ui.available_width() - menu_w - 6.0).max(60.0);
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(label_w, row_h), egui::Sense::click());

        if is_selected {
            ui.painter()
                .rect_filled(rect, 4.0, Color32::from_rgb(22, 56, 50));
            let bar = egui::Rect::from_min_size(rect.min, egui::vec2(2.5, rect.height()));
            ui.painter()
                .rect_filled(bar, 1.5, Color32::from_rgb(76, 214, 174));
        } else if resp.hovered() {
            ui.painter()
                .rect_filled(rect, 4.0, Color32::from_rgb(33, 38, 47));
        }

        let (prefix, text_color) = if !track.exists {
            ("⚠ ", Color32::from_rgb(235, 114, 114))
        } else if is_selected {
            ("▶ ", Color32::from_rgb(132, 240, 204))
        } else if resp.hovered() {
            ("♪ ", Color32::from_rgb(232, 236, 242))
        } else {
            ("♪ ", Color32::from_rgb(186, 194, 206))
        };

        let mut job = egui::text::LayoutJob::single_section(
            format!("{prefix}{}", track.name),
            egui::TextFormat {
                font_id: egui::FontId::proportional(12.0),
                color: text_color,
                strikethrough: if track.exists {
                    Stroke::NONE
                } else {
                    Stroke::new(1.0_f32, text_color)
                },
                ..Default::default()
            },
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width((label_w - 12.0).max(20.0));
        let galley = ui.fonts(|f| f.layout_job(job));
        let text_pos = egui::pos2(rect.min.x + 8.0, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(text_pos, galley, text_color);

        let resp = resp.on_hover_text(tooltip);
        if resp.clicked() {
            *action = Some(TrackSidebarAction::Load(track.path.clone()));
        }
        resp.context_menu(|ui| {
            draw_track_row_menu(ui, idx, track.group.as_deref(), all_groups, action);
        });

        ui.scope(|ui| {
            ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
            ui.visuals_mut().widgets.inactive.bg_fill = Color32::TRANSPARENT;
            ui.spacing_mut().button_padding = egui::vec2(4.0, 1.0);
            ui.menu_button(RichText::new("…").small().weak(), |ui| {
                draw_track_row_menu(ui, idx, track.group.as_deref(), all_groups, action);
            })
            .response
            .on_hover_text("Track actions (move to group / remove)");
        });
    });
}

fn draw_track_row_menu(
    ui: &mut Ui,
    idx: usize,
    current_group: Option<&str>,
    all_groups: &[String],
    action: &mut Option<TrackSidebarAction>,
) {
    if !all_groups.is_empty() {
        draw_move_track_menu_items(ui, idx, current_group, all_groups, action);
        ui.separator();
    }
    if ui
        .button(RichText::new("Remove Track").color(Color32::from_rgb(242, 118, 118)))
        .clicked()
    {
        *action = Some(TrackSidebarAction::RemoveTrack(idx));
        ui.close_menu();
    }
}

fn draw_move_track_menu_items(
    ui: &mut Ui,
    idx: usize,
    current_group: Option<&str>,
    all_groups: &[String],
    action: &mut Option<TrackSidebarAction>,
) {
    ui.label(RichText::new("Move to Group").small().weak());
    if all_groups.is_empty() {
        ui.label(
            RichText::new("Use + Group to create a group")
                .small()
                .italics()
                .weak(),
        );
        return;
    }
    for group in all_groups {
        let is_current = current_group == Some(group.as_str());
        let label = if is_current {
            format!("✔ {group}")
        } else {
            format!("   {group}")
        };
        if ui.button(label).clicked() {
            if !is_current {
                *action = Some(TrackSidebarAction::MoveTrack {
                    idx,
                    group: Some(group.clone()),
                });
            }
            ui.close_menu();
        }
    }
    ui.separator();
    let is_ungrouped = current_group.is_none();
    let label = if is_ungrouped {
        "✔ Ungrouped"
    } else {
        "   Ungrouped"
    };
    if ui.button(label).clicked() {
        if !is_ungrouped {
            *action = Some(TrackSidebarAction::MoveTrack { idx, group: None });
        }
        ui.close_menu();
    }
}

fn draw_horizontal_splitter(
    ui: &mut Ui,
    id: &str,
    height: &mut f32,
    min_h: f32,
    max_h: f32,
    default_h: f32,
    tooltip: &str,
) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 12.0), egui::Sense::hover());
    let resp = ui
        .interact(
            rect,
            ui.make_persistent_id(id),
            egui::Sense::click_and_drag(),
        )
        .on_hover_text(tooltip);
    let active = resp.hovered() || resp.dragged();
    if active {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    if resp.dragged() {
        *height = (*height + resp.drag_delta().y).clamp(min_h, max_h);
    }
    if resp.double_clicked() {
        *height = default_h.clamp(min_h, max_h);
    }

    let line_color = if active {
        Color32::from_rgb(76, 214, 174)
    } else {
        Color32::from_rgb(44, 50, 60)
    };
    let grip_color = if active {
        Color32::from_rgb(104, 232, 186)
    } else {
        Color32::from_rgb(72, 80, 94)
    };
    let y = rect.center().y;
    ui.painter().line_segment(
        [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
        Stroke::new(1.0_f32, line_color),
    );
    let grip = egui::Rect::from_center_size(
        rect.center(),
        egui::vec2(if active { 34.0 } else { 24.0 }, 3.0),
    );
    ui.painter().rect_filled(grip, 1.5, grip_color);
}

#[allow(clippy::too_many_arguments)]
fn draw_vertical_splitter(
    ui: &mut Ui,
    id: &str,
    height: f32,
    total_width: f32,
    fraction: &mut f32,
    min_frac: f32,
    max_frac: f32,
    default_frac: f32,
    tooltip: &str,
) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(12.0, height.max(24.0)), egui::Sense::hover());
    let resp = ui
        .interact(
            rect,
            ui.make_persistent_id(id),
            egui::Sense::click_and_drag(),
        )
        .on_hover_text(tooltip);
    let active = resp.hovered() || resp.dragged();
    if active {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    if resp.dragged() && total_width > 1.0 {
        *fraction = (*fraction + resp.drag_delta().x / total_width).clamp(min_frac, max_frac);
    }
    if resp.double_clicked() {
        *fraction = default_frac.clamp(min_frac, max_frac);
    }

    let line_color = if active {
        Color32::from_rgb(76, 214, 174)
    } else {
        Color32::from_rgb(44, 50, 60)
    };
    let grip_color = if active {
        Color32::from_rgb(104, 232, 186)
    } else {
        Color32::from_rgb(72, 80, 94)
    };
    let x = rect.center().x;
    ui.painter().line_segment(
        [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
        Stroke::new(1.0_f32, line_color),
    );
    let grip = egui::Rect::from_center_size(
        rect.center(),
        egui::vec2(3.0, if active { 34.0 } else { 24.0 }),
    );
    ui.painter().rect_filled(grip, 1.5, grip_color);
}

/// Paints the matching pill drag handle on a native `SidePanel` vertical resize border.
fn paint_border_pill_vertical(ctx: &Context, x: f32, y_range: egui::Rangef) {
    let popup_open = ctx.memory(egui::Memory::any_popup_open);
    let hover_pos = ctx.input(|i| i.pointer.hover_pos());
    let active = !popup_open
        && hover_pos.is_some_and(|p| {
            (p.x - x).abs() <= 6.0
                && p.y >= y_range.min
                && p.y <= y_range.max
                && ctx
                    .layer_id_at(p)
                    .is_none_or(|l| l.order == egui::Order::Background)
        });
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Middle,
        egui::Id::new("sidebar_border_pill"),
    ));
    let cy = y_range.center();
    let (line_color, grip_color, len) = if active {
        (
            Color32::from_rgb(76, 214, 174),
            Color32::from_rgb(104, 232, 186),
            34.0,
        )
    } else {
        (Color32::TRANSPARENT, Color32::from_rgb(72, 80, 94), 24.0)
    };
    if active {
        painter.line_segment(
            [egui::pos2(x, y_range.min), egui::pos2(x, y_range.max)],
            Stroke::new(1.5_f32, line_color),
        );
    }
    let grip = egui::Rect::from_center_size(egui::pos2(x, cy), egui::vec2(3.0, len));
    painter.rect_filled(grip, 1.5, grip_color);
}

/// Paints the matching pill drag handle on a native `TopBottomPanel` horizontal resize border.
fn paint_border_pill_horizontal(ctx: &Context, y: f32, x_range: egui::Rangef) {
    let popup_open = ctx.memory(egui::Memory::any_popup_open);
    let hover_pos = ctx.input(|i| i.pointer.hover_pos());
    let active = !popup_open
        && hover_pos.is_some_and(|p| {
            (p.y - y).abs() <= 6.0
                && p.x >= x_range.min
                && p.x <= x_range.max
                && ctx
                    .layer_id_at(p)
                    .is_none_or(|l| l.order == egui::Order::Background)
        });
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Middle,
        egui::Id::new("bottom_dock_border_pill"),
    ));
    let cx = x_range.center();
    let (line_color, grip_color, len) = if active {
        (
            Color32::from_rgb(76, 214, 174),
            Color32::from_rgb(104, 232, 186),
            34.0,
        )
    } else {
        (Color32::TRANSPARENT, Color32::from_rgb(72, 80, 94), 24.0)
    };
    if active {
        painter.line_segment(
            [egui::pos2(x_range.min, y), egui::pos2(x_range.max, y)],
            Stroke::new(1.5_f32, line_color),
        );
    }
    let grip = egui::Rect::from_center_size(egui::pos2(cx, y), egui::vec2(len, 3.0));
    painter.rect_filled(grip, 1.5, grip_color);
}

fn track_row_tooltip(track: &crate::tracks::SavedTrack) -> String {
    let meta = track.metadata_label();
    if !track.exists {
        format!("{}\nFile no longer exists on disk", track.path.display())
    } else if meta.is_empty() {
        track.path.display().to_string()
    } else {
        format!("{}\n{meta}", track.path.display())
    }
}

fn is_supported_audio_ext(ext: &str) -> bool {
    matches!(
        ext,
        "wav" | "flac" | "mp3" | "ogg" | "m4a" | "aac" | "aiff" | "aif"
    )
}

/// Discovers bundled effects and test fixtures (on-disk on native, compiled-in on `wasm32`).
#[cfg(not(target_arch = "wasm32"))]
fn discover_library() -> Vec<LibraryEntry> {
    let manifest_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf);
    let cwd = std::env::current_dir().ok();
    let roots: Vec<PathBuf> = [cwd, manifest_root].into_iter().flatten().collect();

    let mut entries = Vec::new();
    let dirs = [
        ("effects", "Effects"),
        ("tests/fixtures", "Test Fixtures"),
        ("tests/fixtures/refused", "Test Fixtures"),
    ];
    for (sub, category) in dirs {
        for root in &roots {
            let dir = root.join(sub);
            if !dir.is_dir() {
                continue;
            }
            let mut found: Vec<PathBuf> = std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_file()
                        && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lua"))
                        && p.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| !n.starts_with('.'))
                })
                .collect();
            found.sort();
            for path in found {
                let name = path
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                entries.push(LibraryEntry {
                    name,
                    path,
                    category,
                    bundled: None,
                });
            }
            break;
        }
    }
    entries
}

/// Returns all bundled effects and test fixtures compiled into the WASM binary.
#[cfg(target_arch = "wasm32")]
fn discover_library() -> Vec<LibraryEntry> {
    macro_rules! bundled {
        ($name:literal, $rel:literal, $cat:literal) => {
            LibraryEntry {
                name: $name.to_string(),
                path: PathBuf::from($rel),
                category: $cat,
                bundled: Some(include_str!(concat!("../../", $rel))),
            }
        };
    }
    vec![
        bundled!("bass_treble.lua", "effects/bass_treble.lua", "Effects"),
        bundled!("chorus.lua", "effects/chorus.lua", "Effects"),
        bundled!("crossfeed.lua", "effects/crossfeed.lua", "Effects"),
        bundled!("eq_24.lua", "effects/eq_24.lua", "Effects"),
        bundled!("flanger.lua", "effects/flanger.lua", "Effects"),
        bundled!("karaoke.lua", "effects/karaoke.lua", "Effects"),
        bundled!("leveler.lua", "effects/leveler.lua", "Effects"),
        bundled!("phaser.lua", "effects/phaser.lua", "Effects"),
        bundled!("pitch_shifter.lua", "effects/pitch_shifter.lua", "Effects"),
        bundled!("preamp.lua", "effects/preamp.lua", "Effects"),
        bundled!("reverb.lua", "effects/reverb.lua", "Effects"),
        bundled!("tremolo.lua", "effects/tremolo.lua", "Effects"),
        bundled!("vinyl.lua", "effects/vinyl.lua", "Effects"),
        bundled!("virtual_bass.lua", "effects/virtual_bass.lua", "Effects"),
        bundled!("width.lua", "effects/width.lua", "Effects"),
        bundled!("gain.lua", "tests/fixtures/gain.lua", "Test Fixtures"),
        bundled!("heavy.lua", "tests/fixtures/heavy.lua", "Test Fixtures"),
        bundled!(
            "ui_layout.lua",
            "tests/fixtures/ui_layout.lua",
            "Test Fixtures"
        ),
    ]
}

fn format_instr_badge(stats: &CompileStats) -> (String, Color32, String) {
    if stats.audio_instrs >= 400 && stats.block == 1 {
        (
            format!("⚠ {} audio instrs (heavy)", stats.audio_instrs),
            Color32::from_rgb(245, 128, 104),
            format!(
                "Very heavy frame-by-frame (block=1) graph: {} audio-rate + {} control-rate ({} total; limits: 512 audio / 2048 total)",
                stats.audio_instrs, stats.control_instrs, stats.instrs
            ),
        )
    } else if stats.audio_instrs >= 400 {
        (
            format!(
                "{} audio / {} ctrl",
                stats.audio_instrs, stats.control_instrs
            ),
            Color32::from_rgb(242, 194, 86),
            format!(
                "Large vectorized DSP graph: {} audio-rate + {} control-rate ({} total; limits: 512 audio / 2048 total)",
                stats.audio_instrs, stats.control_instrs, stats.instrs
            ),
        )
    } else if stats.control_instrs >= 64 {
        (
            format!(
                "{} audio / {} ctrl",
                stats.audio_instrs, stats.control_instrs
            ),
            Color32::from_rgb(148, 206, 245),
            format!(
                "Compiled DSP instructions: {} audio-rate (every frame) + {} control-rate (every 32 frames); limits: 512 audio / 2048 total",
                stats.audio_instrs, stats.control_instrs
            ),
        )
    } else {
        (
            format!("{} instrs", stats.instrs),
            Color32::from_rgb(148, 206, 245),
            format!(
                "Compiled DSP instructions: {} audio-rate + {} control-rate (limits: 512 audio / 2048 total)",
                stats.audio_instrs, stats.control_instrs
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remaps_selected_slot_index_after_reorder() {
        // Move down: 0 -> 2 shifts 1->0, 2->1, 0->2, 3 unchanged.
        assert_eq!(remap_index_after_move(0, 0, 2), 2);
        assert_eq!(remap_index_after_move(1, 0, 2), 0);
        assert_eq!(remap_index_after_move(2, 0, 2), 1);
        assert_eq!(remap_index_after_move(3, 0, 2), 3);

        // Move up: 3 -> 1 shifts 1->2, 2->3, 3->1, 0 unchanged.
        assert_eq!(remap_index_after_move(0, 3, 1), 0);
        assert_eq!(remap_index_after_move(1, 3, 1), 2);
        assert_eq!(remap_index_after_move(2, 3, 1), 3);
        assert_eq!(remap_index_after_move(3, 3, 1), 1);
    }
}
