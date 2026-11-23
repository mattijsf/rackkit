// SPDX-License-Identifier: MPL-2.0

//! Persistent UI & session state saved via `eframe::Storage` across restarts.
//!
//! Works alongside `eframe`'s built-in `egui::Memory` persistence (which automatically remembers
//! collapsed/expanded groups, sidebar/panel widths, scroll positions, and window geometry).

use std::collections::HashMap;
use std::path::PathBuf;

use crate::app::ViewMode;
use crate::music::MusicStyle;
use crate::sources::{ChannelMode, SourceKind, SourceParams};
use crate::visuals::{AnalyzerOptions, AnalyzerView, ScopeOptions};

pub(crate) const STATE_STORAGE_KEY: &str = "rackkit_studio_state_v1";
pub(crate) const RACK_STORAGE_KEY: &str = "rackkit_studio_rack_state_v1";

/// Serializable snapshot of `StudioApp` preferences, layout splits, and open session.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PersistedState {
    pub(crate) sidebar_loaded_height: f32,
    pub(crate) sidebar_tracks_height: f32,
    pub(crate) split_controls_fraction: f32,
    pub(crate) analyzer_split_fraction: f32,
    pub(crate) view_mode: ViewMode,
    pub(crate) auto_compile: bool,
    pub(crate) format_on_save: bool,
    pub(crate) show_api_ref: bool,
    pub(crate) show_live_view: bool,

    pub(crate) left_analyzer: AnalyzerView,
    pub(crate) right_analyzer: AnalyzerView,
    pub(crate) analyzer_opts: AnalyzerOptions,
    pub(crate) scope_opts: ScopeOptions,

    pub(crate) selected_device: Option<String>,
    pub(crate) preferred_rate: Option<u32>,
    pub(crate) bypass: bool,
    pub(crate) master_db: f32,
    pub(crate) safety_limiter: bool,

    pub(crate) source_kind: SourceKind,
    pub(crate) music_style: MusicStyle,
    pub(crate) level_db: f32,
    pub(crate) freq_hz: f32,
    pub(crate) sweep_seconds: f32,
    pub(crate) impulse_seconds: f32,
    pub(crate) channel_mode: ChannelMode,
    pub(crate) loop_file: bool,

    pub(crate) loaded_paths: Vec<PathBuf>,
    pub(crate) selected_slot: Option<usize>,
    pub(crate) rack_state: String,
}

impl Default for PersistedState {
    fn default() -> Self {
        let src = SourceParams::default();
        Self {
            sidebar_loaded_height: 135.0,
            sidebar_tracks_height: 220.0,
            split_controls_fraction: 0.42,
            analyzer_split_fraction: 0.50,
            view_mode: ViewMode::Split,
            auto_compile: true,
            format_on_save: true,
            show_api_ref: false,
            show_live_view: true,
            left_analyzer: AnalyzerView::LevelHistory,
            right_analyzer: AnalyzerView::Spectrogram,
            analyzer_opts: AnalyzerOptions::default(),
            scope_opts: ScopeOptions::default(),
            selected_device: None,
            preferred_rate: None,
            bypass: false,
            master_db: 0.0,
            safety_limiter: true,
            source_kind: src.kind,
            music_style: src.music_style,
            level_db: src.level_db,
            freq_hz: src.freq_hz,
            sweep_seconds: src.sweep_seconds,
            impulse_seconds: src.impulse_seconds,
            channel_mode: src.channel_mode,
            loop_file: src.loop_file,
            loaded_paths: Vec::new(),
            selected_slot: None,
            rack_state: String::new(),
        }
    }
}

impl PersistedState {
    /// Loads persisted UI state from `eframe::Storage` (falling back to defaults if absent).
    pub(crate) fn load_from_storage(storage: Option<&dyn eframe::Storage>) -> Option<Self> {
        let storage = storage?;
        let raw = storage.get_string(STATE_STORAGE_KEY)?;
        let mut state = Self::decode(&raw);
        if let Some(rack) = storage.get_string(RACK_STORAGE_KEY) {
            state.rack_state = rack;
        }
        Some(state)
    }

    /// Saves persisted UI state into `eframe::Storage`.
    pub(crate) fn save_to_storage(&self, storage: &mut dyn eframe::Storage) {
        storage.set_string(STATE_STORAGE_KEY, self.encode());
        storage.set_string(RACK_STORAGE_KEY, self.rack_state.clone());
    }

    /// Splits a `Rack::state()` dump into a map of `plugin_id -> raw state line`.
    pub(crate) fn parse_rack_entries(rack_state: &str) -> HashMap<String, String> {
        let mut map = HashMap::new();
        for line in rack_state.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(id) = trimmed.split('\t').next() {
                if !id.is_empty() {
                    map.insert(id.to_string(), trimmed.to_string());
                }
            }
        }
        map
    }

    /// Encodes all UI preferences into a compact, human-readable line-based format.
    pub(crate) fn encode(&self) -> String {
        let mut out = String::from("# rackkit-studio state v1\n");
        push_kv(
            &mut out,
            "sidebar_loaded_height",
            format!("{:.1}", self.sidebar_loaded_height),
        );
        push_kv(
            &mut out,
            "sidebar_tracks_height",
            format!("{:.1}", self.sidebar_tracks_height),
        );
        push_kv(
            &mut out,
            "split_controls_fraction",
            format!("{:.4}", self.split_controls_fraction),
        );
        push_kv(
            &mut out,
            "analyzer_split_fraction",
            format!("{:.4}", self.analyzer_split_fraction),
        );
        push_kv(&mut out, "view_mode", view_mode_key(self.view_mode));
        push_kv(&mut out, "auto_compile", bool_key(self.auto_compile));
        push_kv(&mut out, "format_on_save", bool_key(self.format_on_save));
        push_kv(&mut out, "show_api_ref", bool_key(self.show_api_ref));
        push_kv(&mut out, "show_live_view", bool_key(self.show_live_view));

        push_kv(&mut out, "left_analyzer", analyzer_key(self.left_analyzer));
        push_kv(
            &mut out,
            "right_analyzer",
            analyzer_key(self.right_analyzer),
        );
        push_kv(
            &mut out,
            "analyzer_show_dry",
            bool_key(self.analyzer_opts.show_dry),
        );
        push_kv(
            &mut out,
            "analyzer_show_peak_hold",
            bool_key(self.analyzer_opts.show_peak_hold),
        );
        push_kv(
            &mut out,
            "analyzer_spectro_diff",
            bool_key(self.analyzer_opts.spectro_diff_mode),
        );
        push_kv(
            &mut out,
            "analyzer_history_secs",
            self.analyzer_opts.history_seconds.to_string(),
        );

        push_kv(
            &mut out,
            "scope_window_frames",
            self.scope_opts.window_frames.to_string(),
        );
        push_kv(
            &mut out,
            "scope_trigger",
            bool_key(self.scope_opts.trigger_enabled),
        );
        push_kv(
            &mut out,
            "scope_show_dry",
            bool_key(self.scope_opts.show_dry),
        );
        push_kv(
            &mut out,
            "scope_show_right",
            bool_key(self.scope_opts.show_right),
        );

        if let Some(dev) = &self.selected_device {
            push_kv(&mut out, "selected_device", sanitize_line(dev));
        }
        if let Some(rate) = self.preferred_rate {
            push_kv(&mut out, "preferred_rate", rate.to_string());
        }
        push_kv(&mut out, "bypass", bool_key(self.bypass));
        push_kv(&mut out, "master_db", format!("{:.3}", self.master_db));
        push_kv(&mut out, "safety_limiter", bool_key(self.safety_limiter));

        push_kv(&mut out, "source_kind", source_kind_key(self.source_kind));
        push_kv(&mut out, "music_style", music_style_key(self.music_style));
        push_kv(&mut out, "level_db", format!("{:.3}", self.level_db));
        push_kv(&mut out, "freq_hz", format!("{:.3}", self.freq_hz));
        push_kv(
            &mut out,
            "sweep_seconds",
            format!("{:.3}", self.sweep_seconds),
        );
        push_kv(
            &mut out,
            "impulse_seconds",
            format!("{:.3}", self.impulse_seconds),
        );
        push_kv(
            &mut out,
            "channel_mode",
            channel_mode_key(self.channel_mode),
        );
        push_kv(&mut out, "loop_file", bool_key(self.loop_file));

        if let Some(sel) = self.selected_slot {
            push_kv(&mut out, "selected_slot", sel.to_string());
        }
        for path in &self.loaded_paths {
            let s = path.to_string_lossy();
            if !s.contains('\n') && !s.contains('\r') {
                push_kv(&mut out, "loaded_path", &*s);
            }
        }
        out
    }

    /// Decodes a previously encoded state string, ignoring unknown or malformed lines.
    pub(crate) fn decode(text: &str) -> Self {
        let mut s = Self::default();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let Some((key, val)) = trimmed.split_once('=') else {
                continue;
            };
            s.apply_kv(key, val);
        }
        s
    }

    fn apply_kv(&mut self, key: &str, val: &str) {
        match key {
            "sidebar_loaded_height" => {
                parse_f32_clamped(val, 68.0, 900.0, &mut self.sidebar_loaded_height);
            }
            "sidebar_tracks_height" => {
                parse_f32_clamped(val, 68.0, 900.0, &mut self.sidebar_tracks_height);
            }
            "split_controls_fraction" => {
                parse_f32_clamped(val, 0.18, 0.78, &mut self.split_controls_fraction);
            }
            "analyzer_split_fraction" => {
                parse_f32_clamped(val, 0.22, 0.78, &mut self.analyzer_split_fraction);
            }
            "view_mode" => {
                if let Some(v) = parse_view_mode(val) {
                    self.view_mode = v;
                }
            }
            "auto_compile" => parse_bool_into(val, &mut self.auto_compile),
            "format_on_save" => parse_bool_into(val, &mut self.format_on_save),
            "show_api_ref" => parse_bool_into(val, &mut self.show_api_ref),
            "show_live_view" => parse_bool_into(val, &mut self.show_live_view),
            "left_analyzer" => {
                if let Some(v) = parse_analyzer(val) {
                    self.left_analyzer = v;
                }
            }
            "right_analyzer" => {
                if let Some(v) = parse_analyzer(val) {
                    self.right_analyzer = v;
                }
            }
            "analyzer_show_dry" => parse_bool_into(val, &mut self.analyzer_opts.show_dry),
            "analyzer_show_peak_hold" => {
                parse_bool_into(val, &mut self.analyzer_opts.show_peak_hold);
            }
            "analyzer_spectro_diff" => {
                parse_bool_into(val, &mut self.analyzer_opts.spectro_diff_mode);
            }
            "analyzer_history_secs" => {
                if let Ok(v) = val.parse::<usize>() {
                    if matches!(v, 5 | 10 | 20 | 30) {
                        self.analyzer_opts.history_seconds = v;
                    }
                }
            }
            "scope_window_frames" => {
                if let Ok(v) = val.parse::<usize>() {
                    self.scope_opts.window_frames = v.clamp(64, 4096);
                }
            }
            "scope_trigger" => parse_bool_into(val, &mut self.scope_opts.trigger_enabled),
            "scope_show_dry" => parse_bool_into(val, &mut self.scope_opts.show_dry),
            "scope_show_right" => parse_bool_into(val, &mut self.scope_opts.show_right),
            "selected_device" => {
                if !val.is_empty() {
                    self.selected_device = Some(val.to_string());
                }
            }
            "preferred_rate" => {
                if let Ok(v) = val.parse::<u32>() {
                    if (8_000..=384_000).contains(&v) {
                        self.preferred_rate = Some(v);
                    }
                }
            }
            "bypass" => parse_bool_into(val, &mut self.bypass),
            "master_db" => parse_f32_clamped(val, -24.0, 12.0, &mut self.master_db),
            "safety_limiter" => parse_bool_into(val, &mut self.safety_limiter),
            "source_kind" => {
                if let Some(v) = parse_source_kind(val) {
                    self.source_kind = v;
                }
            }
            "music_style" => {
                if let Some(v) = parse_music_style(val) {
                    self.music_style = v;
                }
            }
            "level_db" => parse_f32_clamped(val, -48.0, 0.0, &mut self.level_db),
            "freq_hz" => parse_f32_clamped(val, 20.0, 20_000.0, &mut self.freq_hz),
            "sweep_seconds" => parse_f32_clamped(val, 1.0, 16.0, &mut self.sweep_seconds),
            "impulse_seconds" => parse_f32_clamped(val, 0.25, 6.0, &mut self.impulse_seconds),
            "channel_mode" => {
                if let Some(v) = parse_channel_mode(val) {
                    self.channel_mode = v;
                }
            }
            "loop_file" => parse_bool_into(val, &mut self.loop_file),
            "selected_slot" => {
                if let Ok(v) = val.parse::<usize>() {
                    self.selected_slot = Some(v);
                }
            }
            "loaded_path" if !val.is_empty() => {
                self.loaded_paths.push(PathBuf::from(val));
            }
            _ => {}
        }
    }
}

fn push_kv(out: &mut String, key: &str, val: impl AsRef<str>) {
    out.push_str(key);
    out.push('=');
    out.push_str(val.as_ref());
    out.push('\n');
}

fn sanitize_line(s: &str) -> String {
    s.replace(['\n', '\r'], " ")
}

fn bool_key(b: bool) -> &'static str {
    if b {
        "1"
    } else {
        "0"
    }
}

fn parse_bool_into(val: &str, dst: &mut bool) {
    match val {
        "1" | "true" => *dst = true,
        "0" | "false" => *dst = false,
        _ => {}
    }
}

fn parse_f32_clamped(val: &str, min: f32, max: f32, dst: &mut f32) {
    if let Ok(v) = val.parse::<f32>() {
        if v.is_finite() {
            *dst = v.clamp(min, max);
        }
    }
}

fn view_mode_key(m: ViewMode) -> &'static str {
    match m {
        ViewMode::Split => "split",
        ViewMode::Controls => "controls",
        ViewMode::Editor => "editor",
    }
}

fn parse_view_mode(s: &str) -> Option<ViewMode> {
    match s {
        "split" => Some(ViewMode::Split),
        "controls" => Some(ViewMode::Controls),
        "editor" => Some(ViewMode::Editor),
        _ => None,
    }
}

fn analyzer_key(v: AnalyzerView) -> &'static str {
    match v {
        AnalyzerView::LevelHistory => "level_history",
        AnalyzerView::GainStereoHistory => "gain_stereo",
        AnalyzerView::LevelHistogram => "level_histogram",
        AnalyzerView::EqDiff => "eq_diff",
        AnalyzerView::Spectrogram => "spectrogram",
        AnalyzerView::Spectrum => "spectrum",
        AnalyzerView::Scope => "scope",
    }
}

fn parse_analyzer(s: &str) -> Option<AnalyzerView> {
    match s {
        "level_history" => Some(AnalyzerView::LevelHistory),
        "gain_stereo" => Some(AnalyzerView::GainStereoHistory),
        "level_histogram" => Some(AnalyzerView::LevelHistogram),
        "eq_diff" => Some(AnalyzerView::EqDiff),
        "spectrogram" => Some(AnalyzerView::Spectrogram),
        "spectrum" => Some(AnalyzerView::Spectrum),
        "scope" => Some(AnalyzerView::Scope),
        _ => None,
    }
}

fn source_kind_key(k: SourceKind) -> &'static str {
    match k {
        SourceKind::Music => "music",
        SourceKind::Sine => "sine",
        SourceKind::LogSweep => "log_sweep",
        SourceKind::WhiteNoise => "white_noise",
        SourceKind::PinkNoise => "pink_noise",
        SourceKind::Impulse => "impulse",
        SourceKind::GatedBurst => "gated_burst",
        SourceKind::TwoTone => "two_tone",
        SourceKind::Silence => "silence",
        SourceKind::AudioFile => "audio_file",
    }
}

fn parse_source_kind(s: &str) -> Option<SourceKind> {
    match s {
        "music" => Some(SourceKind::Music),
        "sine" => Some(SourceKind::Sine),
        "log_sweep" => Some(SourceKind::LogSweep),
        "white_noise" => Some(SourceKind::WhiteNoise),
        "pink_noise" => Some(SourceKind::PinkNoise),
        "impulse" => Some(SourceKind::Impulse),
        "gated_burst" => Some(SourceKind::GatedBurst),
        "two_tone" => Some(SourceKind::TwoTone),
        "silence" => Some(SourceKind::Silence),
        "audio_file" => Some(SourceKind::AudioFile),
        _ => None,
    }
}

fn music_style_key(s: MusicStyle) -> &'static str {
    match s {
        MusicStyle::NeoSoul => "neo_soul",
        MusicStyle::AcousticPluck => "acoustic_pluck",
        MusicStyle::DeepHouse => "deep_house",
        MusicStyle::DrumsAndBass => "drums_and_bass",
    }
}

fn parse_music_style(s: &str) -> Option<MusicStyle> {
    match s {
        "neo_soul" => Some(MusicStyle::NeoSoul),
        "acoustic_pluck" => Some(MusicStyle::AcousticPluck),
        "deep_house" => Some(MusicStyle::DeepHouse),
        "drums_and_bass" => Some(MusicStyle::DrumsAndBass),
        _ => None,
    }
}

fn channel_mode_key(m: ChannelMode) -> &'static str {
    match m {
        ChannelMode::Stereo => "stereo",
        ChannelMode::LeftOnly => "left_only",
        ChannelMode::RightOnly => "right_only",
        ChannelMode::OutOfPhase => "out_of_phase",
    }
}

fn parse_channel_mode(s: &str) -> Option<ChannelMode> {
    match s {
        "stereo" => Some(ChannelMode::Stereo),
        "left_only" => Some(ChannelMode::LeftOnly),
        "right_only" => Some(ChannelMode::RightOnly),
        "out_of_phase" => Some(ChannelMode::OutOfPhase),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_full_studio_ui_state() {
        let original = PersistedState {
            sidebar_loaded_height: 184.5,
            sidebar_tracks_height: 312.5,
            split_controls_fraction: 0.375,
            analyzer_split_fraction: 0.625,
            view_mode: ViewMode::Controls,
            auto_compile: false,
            format_on_save: false,
            show_api_ref: true,
            show_live_view: false,
            left_analyzer: AnalyzerView::EqDiff,
            right_analyzer: AnalyzerView::LevelHistogram,
            analyzer_opts: AnalyzerOptions {
                show_dry: false,
                show_peak_hold: false,
                spectro_diff_mode: true,
                history_seconds: 20,
            },
            scope_opts: ScopeOptions {
                window_frames: 1024,
                trigger_enabled: false,
                show_dry: false,
                show_right: false,
            },
            selected_device: Some("Studio DAC".to_string()),
            preferred_rate: Some(48_000),
            bypass: true,
            master_db: -3.5,
            safety_limiter: false,
            source_kind: SourceKind::AudioFile,
            music_style: MusicStyle::DeepHouse,
            level_db: -9.0,
            freq_hz: 1000.0,
            sweep_seconds: 8.0,
            impulse_seconds: 1.5,
            channel_mode: ChannelMode::OutOfPhase,
            loop_file: false,
            loaded_paths: vec![
                PathBuf::from("/tmp/reverb.lua"),
                PathBuf::from("/tmp/chorus.lua"),
            ],
            selected_slot: Some(1),
            rack_state: String::new(),
        };

        let encoded = original.encode();
        let decoded = PersistedState::decode(&encoded);
        assert_eq!(decoded, original);

        // Unknown / garbage lines are ignored without breaking defaults.
        let partial =
            PersistedState::decode("future_key=hello\nmaster_db=not_a_number\nbypass=1\n");
        assert!(partial.bypass);
        assert_eq!(partial.master_db, 0.0);
        assert_eq!(partial.view_mode, ViewMode::Split);

        let entries =
            PersistedState::parse_rack_entries("nl.mattix.rackkit.reverb\t1\tdecay=2.5\n\n");
        assert_eq!(
            entries.get("nl.mattix.rackkit.reverb").map(String::as_str),
            Some("nl.mattix.rackkit.reverb\t1\tdecay=2.5")
        );
    }
}
