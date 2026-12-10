// SPDX-License-Identifier: MPL-2.0

//! In-app Lua DSP script editor with line numbers, rich Lua/rackkit syntax highlighting,
//! error-line & active-line highlighting, caret-anchored autocomplete, smart indentation,
//! live signature/API context help, clickable API snippet reference, and starter templates.

use std::sync::Arc;
use std::time::Duration;

use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat};
use egui::{
    Align2, Area, Color32, CornerRadius, FontId, Frame, Id, Key, Modifiers, Order, Pos2, Rect,
    RichText, ScrollArea, Sense, Stroke, TextEdit, Ui, Vec2,
};
use web_time::Instant;

use crate::engine_bridge::{Effect, Kind, Param};

use crate::live_view::{format_probe_scalar, LiveProbeRuntime, ProbeKind, ProbeReadout};
use crate::loader::RefusalError;
use crate::lua_api::{
    char_to_byte_idx, compute_completions, context_help_at_cursor, drag_decimals_for_step,
    format_lua_number, format_lua_number_fixed, hover_help_at_char, insert_missing_paren_option,
    insert_missing_table_option, inspect_call_at_cursor, inspect_line_literals,
    inspect_numeric_local_at_line, replace_byte_range, CallArg, CallArgValue, CallInspection,
    CompletionItem, CompletionKind, CompletionResult, HoverInfo, CTX_FIELDS, GRAPH_PRIMITIVES,
    LUA_KEYWORDS, PARAM_METHODS, TOP_LEVEL_API,
};
use crate::widgets::ControlAction;

/// Starter templates for creating a new Lua effect inside `rackkit-studio`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScriptTemplate {
    pub(crate) name: &'static str,
    pub(crate) source: &'static str,
}

pub(crate) const TEMPLATES: [ScriptTemplate; 4] = [
    ScriptTemplate {
        name: "Gain (Minimal)",
        source: r#"plugin {
  id      = "example.studio.gain",
  name    = "Custom Gain",
  version = "1.0.0",
  author  = "You",
  about   = "Broadband decibel gain stage.",
}

local gain = param.number {
  id = "gain", name = "Gain", min = -24, max = 12, default = 0, unit = "db",
  help = "Output gain in decibels.",
}

presets {
  { name = "Unity", values = { gain = 0 } },
  { name = "Cut -6 dB", values = { gain = -6 } },
  { name = "Boost +3 dB", values = { gain = 3 } },
}

function build(g, ctx)
  local out = {}
  for ch = 0, ctx.channels - 1 do
    out[ch] = g.gain { input = g.input(ch), db = gain }
  end
  return out
end
"#,
    },
    ScriptTemplate {
        name: "Filter + UI Layout",
        source: r#"plugin {
  id      = "example.studio.filter",
  name    = "Resonant Filter",
  version = "1.0.0",
  author  = "You",
  about   = "Switchable low-pass filter with soft saturation.",
}

local freq = param.number {
  id = "freq", name = "Cutoff", min = 80, max = 16000, default = 2400, unit = "hz",
  help = "Low-pass corner frequency.",
}
local q = param.number {
  id = "q", name = "Resonance", min = 0.5, max = 8, default = 0.707,
  help = "Filter Q factor.",
}
local drive_on = param.toggle {
  id = "drive_on", name = "Enable Drive", default = false,
}
local drive = param.number {
  id = "drive", name = "Drive", min = 1, max = 6, default = 2,
  help = "Soft-clip saturation drive.",
}

ui {
  group("Filter", {
    slider(freq),
    slider(q),
  }),
  group("Saturation", {
    slider(drive),
    label("Runs after the low-pass filter."),
  }, { enabledBy = drive_on }),
}

function build(g, ctx)
  local out = {}
  for ch = 0, ctx.channels - 1 do
    local lp = g.biquad { input = g.input(ch), kind = "lowpass", freq = freq, q = q }
    local sat = g.softclip { input = lp, drive = drive, knee = 0.7 }
    out[ch] = g.crossfade(lp, sat, drive_on)
  end
  return out
end
"#,
    },
    ScriptTemplate {
        name: "Stereo Echo (Delay + Feedback)",
        source: r#"plugin {
  id      = "example.studio.echo",
  name    = "Stereo Echo",
  version = "1.0.0",
  author  = "You",
  about   = "Damped stereo feedback delay.",
}

local time_ms = param.number {
  id = "time", name = "Time", min = 20, max = 600, default = 220, unit = "ms",
  help = "Delay time in milliseconds.",
}
local feedback = param.number {
  id = "feedback", name = "Feedback", min = 0, max = 0.85, default = 0.4,
  unit = "pc", display = { scale = 100 },
}
local mix = param.number {
  id = "mix", name = "Mix", min = 0, max = 1, default = 0.35,
  unit = "pc", display = { scale = 100, zero = "DRY" },
}

function build(g, ctx)
  local sr = ctx.sampleRate
  local max_samples = math.floor(0.65 * sr)
  local delay_samples = g.mul(time_ms, sr / 1000)
  local out = {}
  for ch = 0, ctx.channels - 1 do
    local dry = g.input(ch)
    local name = "echo_" .. ch
    local fb = g.mul(g.tapOut(name), feedback)
    local damped = g.onepole { input = fb, coeff = 0.4 }
    local delayed = g.delay {
      input = g.add(dry, damped),
      time = delay_samples,
      maxTime = max_samples,
      interp = "linear",
    }
    g.tapIn(name, g.sanitise(delayed))
    out[ch] = g.crossfade(dry, delayed, mix)
  end
  return out
end
"#,
    },
    ScriptTemplate {
        name: "Broken Script (Refusal Demo)",
        source: r#"plugin {
  id      = "example.studio.broken",
  name    = "Broken Demo",
  version = "1.0.0",
  about   = "Demonstrates clear script refusal diagnostics.",
}

function build(g, ctx)
  local out = {}
  for ch = 0, ctx.channels - 1 do
    -- Missing required 'q' argument on biquad:
    out[ch] = g.biquad { input = g.input(ch), kind = "lowpass", freq = 1000 }
  end
  return out
end
"#,
    },
];

/// Read-only live DSP probe context passed to the editor when `Live View` is active.
pub(crate) struct LiveEditorContext<'a> {
    pub(crate) runtime: &'a LiveProbeRuntime,
    pub(crate) effect: Option<&'a Effect>,
    pub(crate) playing: bool,
}

/// Outcome returned by `draw_lua_editor` on each frame.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct EditorOutcome {
    /// Whether `source` was modified this frame.
    pub(crate) edited: bool,
    /// Whether the edit came from the live REPL argument tweaker (use snappy auto-compile).
    pub(crate) fast_compile: bool,
}

#[derive(Debug, Clone)]
struct ArgDragState {
    key: String,
    value: f64,
    decimals: usize,
    anchor_x: Option<f32>,
    last_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HoverDwellKey {
    Probe(usize),
    Error(usize),
    Api(String),
}

#[derive(Debug, Clone)]
struct HoverDwell {
    key: HoverDwellKey,
    pos: Pos2,
    since: Instant,
}

#[derive(Debug, Clone)]
struct CachedGalley {
    hash: u64,
    len: usize,
    error_line: Option<usize>,
    highlight_line: Option<usize>,
    galley: Arc<egui::Galley>,
}

#[derive(Debug, Clone)]
struct CachedLocalNums {
    hash: u64,
    len: usize,
    entries: Vec<(usize, CallArg)>,
}

/// Persistent UI state for the Lua editor's autocomplete popup, caret tracking, live view, and API helper.
#[derive(Debug)]
pub(crate) struct EditorState {
    pub(crate) show_api_ref: bool,
    pub(crate) show_live_view: bool,
    pinned_probe_lines: Vec<usize>,
    api_filter: String,
    active_slot: u64,
    cursor_char: usize,
    explicit_complete: bool,
    dismissed_at_cursor: Option<usize>,
    selected_idx: usize,
    last_completions: Option<CompletionResult>,
    pending_insert: Option<(String, Option<usize>)>,
    pending_jump_line: Option<usize>,
    /// Active inline REPL text-edit target `(call_name, arg_key)`.
    arg_edit_target: Option<(String, String)>,
    arg_edit_buf: String,
    arg_edit_needs_focus: bool,
    /// Active horizontal drag state for scrubbing numeric literals with locked width & position.
    arg_drag: Option<ArgDragState>,
    /// Dwell timer so hover popups only appear after the pointer pauses on a symbol.
    hover_dwell: Option<HoverDwell>,
    /// Brief cooldown after typing, clicking, or scrolling so popups never interrupt editing.
    suppress_hover_until: Option<Instant>,
    /// Cached syntax-highlighted text galley so unchanged frames skip tokenization & shaping.
    cached_galley: Option<CachedGalley>,
    /// Cached `local CONST = <num>` entries so overlay rendering avoids per-frame re-parsing.
    cached_local_nums: Option<CachedLocalNums>,
}

impl Default for EditorState {
    fn default() -> Self {
        Self {
            show_api_ref: false,
            show_live_view: true,
            pinned_probe_lines: Vec::new(),
            api_filter: String::new(),
            active_slot: 0,
            cursor_char: 0,
            explicit_complete: false,
            dismissed_at_cursor: None,
            selected_idx: 0,
            last_completions: None,
            pending_insert: None,
            pending_jump_line: None,
            arg_edit_target: None,
            arg_edit_buf: String::new(),
            arg_edit_needs_focus: false,
            arg_drag: None,
            hover_dwell: None,
            suppress_hover_until: None,
            cached_galley: None,
            cached_local_nums: None,
        }
    }
}

impl EditorState {
    pub(crate) fn is_autocomplete_open(&self) -> bool {
        self.last_completions.is_some()
    }

    fn reset_for_slot(&mut self, id_salt: u64) {
        self.active_slot = id_salt;
        self.last_completions = None;
        self.explicit_complete = false;
        self.dismissed_at_cursor = None;
        self.selected_idx = 0;
        self.cursor_char = 0;
        self.pinned_probe_lines.clear();
        self.arg_edit_target = None;
        self.arg_drag = None;
        self.hover_dwell = None;
        self.suppress_hover_until = None;
        self.cached_galley = None;
        self.cached_local_nums = None;
    }
}

fn layout_lua_cached(
    ui: &Ui,
    text: &str,
    font_id: &FontId,
    error_line: Option<usize>,
    highlight_line: Option<usize>,
    cached: &mut Option<CachedGalley>,
) -> Arc<egui::Galley> {
    let hash = fnv1a_hash(text.as_bytes());
    if let Some(c) = cached.as_ref() {
        if c.hash == hash
            && c.len == text.len()
            && c.error_line == error_line
            && c.highlight_line == highlight_line
        {
            return Arc::clone(&c.galley);
        }
    }
    let job = highlight_lua(text, font_id, error_line, highlight_line);
    let galley = ui.fonts(|f| f.layout_job(job));
    *cached = Some(CachedGalley {
        hash,
        len: text.len(),
        error_line,
        highlight_line,
        galley: Arc::clone(&galley),
    });
    galley
}

fn cached_local_numeric_args(source: &str, state: &mut EditorState) -> Vec<(usize, CallArg)> {
    let src_hash = fnv1a_hash(source.as_bytes());
    let stale = state
        .cached_local_nums
        .as_ref()
        .is_none_or(|c| c.hash != src_hash || c.len != source.len());
    if stale {
        let line_count = source.split('\n').count();
        let mut entries = Vec::new();
        for ln in 1..=line_count {
            if let Some(arg) = inspect_numeric_local_at_line(source, ln) {
                entries.push((ln, arg));
            }
        }
        state.cached_local_nums = Some(CachedLocalNums {
            hash: src_hash,
            len: source.len(),
            entries,
        });
    }
    state
        .cached_local_nums
        .as_ref()
        .map(|c| c.entries.clone())
        .unwrap_or_default()
}

fn fnv1a_hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn compute_pinned_strip_height(
    active_live: Option<&LiveEditorContext<'_>>,
    pinned_lines: &[usize],
) -> f32 {
    if active_live.is_some_and(|lv| {
        pinned_lines
            .iter()
            .any(|&ln| lv.runtime.readout_for_line(ln).is_some())
    }) {
        76.0
    } else {
        0.0
    }
}

fn apply_pending_editor_actions(
    source: &mut String,
    state: &mut EditorState,
    changed: &mut bool,
) -> Option<usize> {
    let mut force_cursor: Option<usize> = None;
    if let Some((snippet, offset)) = state.pending_insert.take() {
        let pos = state.cursor_char.min(source.chars().count());
        let new_pos = splice_text(source, pos, pos, &snippet, offset);
        force_cursor = Some(new_pos);
        state.cursor_char = new_pos;
        state.last_completions = None;
        *changed = true;
    }
    if let Some(target_line) = state.pending_jump_line.take() {
        let idx = line_start_char_idx(source, target_line);
        force_cursor = Some(idx);
        state.cursor_char = idx;
    }
    force_cursor
}

const RACKKIT_DSL: &[&str] = &[
    "plugin", "param", "presets", "ui", "slider", "toggle", "choice", "label", "group", "build",
    "math",
];

/// Draws the line-numbered, syntax-highlighted Lua source editor with autocomplete,
/// smart indentation, live signature help, error callouts, REPL argument tweaker, and API reference.
pub(crate) fn draw_lua_editor(
    ui: &mut Ui,
    source: &mut String,
    refusal: Option<&RefusalError>,
    id_salt: u64,
    state: &mut EditorState,
    live: Option<&LiveEditorContext<'_>>,
    control_actions: &mut Vec<ControlAction>,
) -> EditorOutcome {
    if state.active_slot != id_salt {
        state.reset_for_slot(id_salt);
    }

    let mut changed = false;
    let mut fast_compile = false;
    let error_line = refusal.and_then(|r| r.line);
    let text_id = ui.make_persistent_id(("lua_editor_text", id_salt));
    let had_focus = ui.ctx().memory(|m| m.has_focus(text_id));

    let active_live = if state.show_live_view { live } else { None };
    let pinned_strip_h = compute_pinned_strip_height(active_live, &state.pinned_probe_lines);

    // Reserve fixed space at the bottom for the REPL arg tweaker, 2-row footer, and optional drawers.
    let arg_bar_h = if state.show_live_view { 32.0 } else { 0.0 };
    let api_drawer_h = if state.show_api_ref {
        170.0_f32.min((ui.available_height() * 0.36).max(110.0))
    } else {
        0.0
    };
    let footer_h = 44.0;
    let block_gap = 2.0_f32;
    let step_gap = ui.spacing().item_spacing.y + block_gap;
    let gap_count = 1
        + usize::from(pinned_strip_h > 0.0)
        + usize::from(arg_bar_h > 0.0)
        + usize::from(api_drawer_h > 0.0);
    let extra_gaps = step_gap * gap_count as f32 + 2.0;
    let editor_h =
        (ui.available_height() - footer_h - arg_bar_h - api_drawer_h - pinned_strip_h - extra_gaps)
            .max(100.0);

    // 1. Apply any pending snippet insertion or jump-to-line triggered from the drawers/footer.
    let mut force_cursor = apply_pending_editor_actions(source, state, &mut changed);

    // 2. Intercept autocomplete & smart-indent keys BEFORE TextEdit consumes them.
    let popup_accepted = if had_focus {
        handle_editor_keyboard(ui, source, state, &mut force_cursor, &mut changed)
    } else {
        false
    };

    let font_id = FontId::monospace(12.5);
    let (active_line, active_col) = cursor_line_col(source, state.cursor_char);

    // 3. Render scrollable gutter + syntax-highlighted TextEdit + live inline overlays.
    let scroll_out = draw_editor_scroll_area(
        ui,
        source,
        &font_id,
        text_id,
        id_salt,
        editor_h,
        error_line,
        active_line,
        had_focus,
        force_cursor,
        active_live,
        state,
        &mut changed,
        control_actions,
    );

    if let Some((start, end, ref replacement)) = scroll_out.inline_source_edit {
        apply_source_byte_edit(ui.ctx(), source, text_id, start, end, replacement, state);
        changed = true;
        fast_compile = true;
    }

    if let Some(line) = scroll_out.toggle_pin_line {
        toggle_pinned_probe(&mut state.pinned_probe_lines, line);
    }

    // Floating hover tooltips with dwell delay & edit/click suppression so they never flash while editing.
    draw_delayed_hover_popups(
        ui,
        source,
        refusal,
        id_salt,
        active_live,
        &scroll_out,
        state,
    );

    // 4. Refresh & draw floating caret-anchored autocomplete popup.
    if update_and_draw_autocomplete(
        ui,
        source,
        id_salt,
        text_id,
        scroll_out.caret_screen_pos,
        scroll_out.has_focus_now,
        scroll_out.edited_this_frame,
        popup_accepted,
        state,
    ) {
        changed = true;
    }

    // 4b. Optional pinned Strudel-style expanded live probe strip.
    if pinned_strip_h > 0.0 {
        if let Some(lv) = active_live {
            ui.add_space(block_gap);
            draw_pinned_probes_strip(ui, lv, &mut state.pinned_probe_lines);
        }
    }

    // 4c. Fixed-height REPL-like API argument & parameter option tweaker bar.
    if arg_bar_h > 0.0 {
        ui.add_space(block_gap);
        if draw_api_arg_tweaker_bar(ui, source, id_salt, text_id, arg_bar_h, state) {
            changed = true;
            fast_compile = true;
        }
    }

    // 5. Fixed-height live signature / diagnostic footer (never shifts editor layout).
    ui.add_space(block_gap);
    let probe_count = active_live.map_or(0, |lv| lv.runtime.readouts.len());
    draw_editor_footer(
        ui,
        source,
        refusal,
        active_line,
        active_col,
        footer_h,
        probe_count,
        state,
    );

    // 6. Optional Quick API Reference & Snippet Inserter drawer.
    if state.show_api_ref {
        ui.add_space(block_gap);
        draw_api_reference_drawer(ui, state, api_drawer_h);
    }

    EditorOutcome {
        edited: changed,
        fast_compile,
    }
}

struct EditorScrollOutput {
    caret_screen_pos: Option<Pos2>,
    has_focus_now: bool,
    edited_this_frame: bool,
    hovered_probe: Option<(Pos2, usize)>,
    hovered_error: Option<Pos2>,
    hovered_code_char: Option<(Pos2, usize)>,
    toggle_pin_line: Option<usize>,
    inline_source_edit: Option<(usize, usize, String)>,
}

#[expect(clippy::too_many_arguments, reason = "editor scroll view coordination")]
fn draw_editor_scroll_area(
    ui: &mut Ui,
    source: &mut String,
    font_id: &FontId,
    text_id: Id,
    id_salt: u64,
    editor_h: f32,
    error_line: Option<usize>,
    active_line: usize,
    had_focus: bool,
    force_cursor: Option<usize>,
    active_live: Option<&LiveEditorContext<'_>>,
    state: &mut EditorState,
    changed: &mut bool,
    control_actions: &mut Vec<ControlAction>,
) -> EditorScrollOutput {
    let mut caret_screen_pos: Option<Pos2> = None;
    let mut has_focus_now = had_focus;
    let mut edited_this_frame = false;
    let mut hovered_probe: Option<(Pos2, usize)> = None;
    let mut hovered_error: Option<Pos2> = None;
    let mut hovered_code_char: Option<(Pos2, usize)> = None;
    let mut toggle_pin_line: Option<usize> = None;
    let mut inline_source_edit: Option<(usize, usize, String)> = None;

    ScrollArea::both()
        .id_salt(("lua_editor_scroll", id_salt))
        .max_height(editor_h)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let scroll_clip = ui.clip_rect();
            ui.horizontal_top(|ui| {
                let probe_rt = active_live.map(|lv| lv.runtime);
                let gutter_rect = draw_line_gutter(
                    ui,
                    source,
                    font_id,
                    error_line,
                    active_line,
                    had_focus,
                    probe_rt,
                );
                ui.add_space(6.0);

                let highlight_line = had_focus.then_some(active_line);
                let mut cached = state.cached_galley.take();
                let mut layouter = |ui: &Ui, text: &str, _wrap_width: f32| {
                    layout_lua_cached(ui, text, font_id, error_line, highlight_line, &mut cached)
                };

                let mut output = TextEdit::multiline(source)
                    .id(text_id)
                    .code_editor()
                    .desired_width(ui.available_width().max(320.0))
                    .desired_rows(20)
                    .lock_focus(true)
                    .layouter(&mut layouter)
                    .show(ui);
                state.cached_galley = cached;

                if let Some(new_pos) = force_cursor {
                    let range = CCursorRange::one(CCursor::new(new_pos));
                    output.state.cursor.set_char_range(Some(range));
                    output.state.store(ui.ctx(), output.response.id);
                    output.response.request_focus();
                } else if let Some(range) = output.cursor_range {
                    state.cursor_char = range.primary.ccursor.index;
                }

                if output.response.changed() {
                    *changed = true;
                    edited_this_frame = true;
                    state.dismissed_at_cursor = None;
                }
                has_focus_now = output.response.has_focus() || force_cursor.is_some();

                let cursor_rect = output
                    .galley
                    .pos_from_ccursor(CCursor::new(state.cursor_char));
                caret_screen_pos = Some(Pos2::new(
                    output.galley_pos.x + cursor_rect.min.x,
                    output.galley_pos.y + cursor_rect.max.y + 4.0,
                ));

                let mut over_inline_widget = false;
                if state.show_live_view {
                    draw_live_code_overlays(
                        ui,
                        source,
                        &output.galley,
                        output.galley_pos,
                        id_salt,
                        active_line,
                        active_live,
                        state,
                        &mut hovered_probe,
                        &mut toggle_pin_line,
                        &mut inline_source_edit,
                        &mut over_inline_widget,
                        control_actions,
                    );
                }

                detect_editor_hover_targets(
                    ui,
                    &output.galley,
                    output.galley_pos,
                    gutter_rect,
                    scroll_clip,
                    error_line,
                    over_inline_widget || hovered_probe.is_some(),
                    &mut hovered_error,
                    &mut hovered_code_char,
                );
            });
        });

    EditorScrollOutput {
        caret_screen_pos,
        has_focus_now,
        edited_this_frame,
        hovered_probe,
        hovered_error,
        hovered_code_char,
        toggle_pin_line,
        inline_source_edit,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "pointer hit-test for hover cards"
)]
fn detect_editor_hover_targets(
    ui: &Ui,
    galley: &egui::Galley,
    galley_pos: Pos2,
    gutter_rect: Rect,
    scroll_clip: Rect,
    error_line: Option<usize>,
    over_inline_widget: bool,
    hovered_error: &mut Option<Pos2>,
    hovered_code_char: &mut Option<(Pos2, usize)>,
) {
    let pointer_down = ui.input(|i| i.pointer.any_down());
    let Some(ptr) = ui.ctx().pointer_hover_pos() else {
        return;
    };
    if pointer_down || !scroll_clip.contains(ptr) {
        return;
    }

    // 1. Check red error line hover across both the gutter and full code row.
    if let Some(err_ln) = error_line {
        if let Some(row) = galley.rows.get(err_ln.saturating_sub(1)) {
            let row_top = galley_pos.y + row.rect.min.y;
            let row_bottom = galley_pos.y + row.rect.max.y;
            let in_band = ptr.y >= row_top - 1.0 && ptr.y <= row_bottom + 1.0;
            let in_x = ptr.x >= gutter_rect.left() && ptr.x <= scroll_clip.right();
            if in_band && in_x {
                *hovered_error = Some(Pos2::new(ptr.x + 10.0, row_bottom + 6.0));
                return;
            }
        }
    }

    if over_inline_widget {
        return;
    }

    // 2. Check hover over an actual token on a code row for API Reference hover card.
    let rel = ptr - galley_pos;
    if rel.x < 0.0 || rel.y < 0.0 {
        return;
    }
    for row in &galley.rows {
        if rel.y >= row.rect.min.y && rel.y <= row.rect.max.y {
            if rel.x <= row.rect.max.x + 4.0 {
                let cursor = galley.cursor_from_pos(rel);
                let row_bottom = galley_pos.y + row.rect.max.y;
                *hovered_code_char =
                    Some((Pos2::new(ptr.x, row_bottom + 6.0), cursor.ccursor.index));
            }
            break;
        }
    }
}

fn toggle_pinned_probe(pinned: &mut Vec<usize>, line: usize) {
    if let Some(pos) = pinned.iter().position(|&l| l == line) {
        pinned.remove(pos);
    } else {
        if pinned.len() >= 3 {
            pinned.remove(0);
        }
        pinned.push(line);
    }
}

fn handle_editor_keyboard(
    ui: &Ui,
    source: &mut String,
    state: &mut EditorState,
    force_cursor: &mut Option<usize>,
    changed: &mut bool,
) -> bool {
    let (ctrl_space, key_up, key_down, key_esc, key_tab, key_enter) =
        intercept_editor_keys(ui, state.last_completions.is_some());

    if ctrl_space {
        state.explicit_complete = true;
        state.dismissed_at_cursor = None;
    }
    if let Some(comp) = state.last_completions.clone() {
        if key_esc {
            state.last_completions = None;
            state.explicit_complete = false;
            state.dismissed_at_cursor = Some(state.cursor_char);
        } else if key_up && !comp.items.is_empty() {
            state.selected_idx = if state.selected_idx == 0 {
                comp.items.len() - 1
            } else {
                state.selected_idx - 1
            };
        } else if key_down && !comp.items.is_empty() {
            state.selected_idx = (state.selected_idx + 1) % comp.items.len();
        } else if (key_tab || key_enter) && !comp.items.is_empty() {
            let item = &comp.items[state.selected_idx.min(comp.items.len() - 1)];
            let new_pos = apply_completion(source, &comp, item);
            *force_cursor = Some(new_pos);
            state.cursor_char = new_pos;
            state.last_completions = None;
            state.explicit_complete = false;
            state.dismissed_at_cursor = None;
            *changed = true;
            return true;
        }
    } else if key_tab {
        let pos = state.cursor_char.min(source.chars().count());
        let new_pos = splice_text(source, pos, pos, "  ", None);
        *force_cursor = Some(new_pos);
        state.cursor_char = new_pos;
        *changed = true;
    } else if key_enter {
        let pos = state.cursor_char.min(source.chars().count());
        let indent = compute_auto_indent(source, pos);
        let inserted = format!("\n{indent}");
        let new_pos = splice_text(source, pos, pos, &inserted, None);
        *force_cursor = Some(new_pos);
        state.cursor_char = new_pos;
        *changed = true;
    }
    false
}

#[expect(clippy::too_many_arguments, reason = "autocomplete popup coordination")]
fn update_and_draw_autocomplete(
    ui: &Ui,
    source: &mut String,
    id_salt: u64,
    text_id: Id,
    caret_screen_pos: Option<Pos2>,
    has_focus_now: bool,
    edited_this_frame: bool,
    popup_accepted: bool,
    state: &mut EditorState,
) -> bool {
    if has_focus_now && !popup_accepted {
        if edited_this_frame || state.explicit_complete || state.last_completions.is_some() {
            let dismissed_here = state.dismissed_at_cursor == Some(state.cursor_char);
            if !dismissed_here {
                let next = compute_completions(source, state.cursor_char, state.explicit_complete);
                if let Some(res) = next {
                    state.selected_idx = state.selected_idx.min(res.items.len().saturating_sub(1));
                    state.last_completions = Some(res);
                } else {
                    state.last_completions = None;
                    state.explicit_complete = false;
                }
            }
        }
    } else if !has_focus_now {
        state.last_completions = None;
        state.explicit_complete = false;
    }

    if let (Some(comp), Some(pos)) = (state.last_completions.clone(), caret_screen_pos) {
        if let Some(clicked_idx) =
            draw_autocomplete_popup(ui.ctx(), id_salt, pos, &comp, state.selected_idx)
        {
            let item = &comp.items[clicked_idx];
            let new_pos = apply_completion(source, &comp, item);
            state.cursor_char = new_pos;
            state.last_completions = None;
            state.explicit_complete = false;
            state.dismissed_at_cursor = None;
            if let Some(mut te_state) = TextEdit::load_state(ui.ctx(), text_id) {
                te_state
                    .cursor
                    .set_char_range(Some(CCursorRange::one(CCursor::new(new_pos))));
                te_state.store(ui.ctx(), text_id);
            }
            ui.ctx().memory_mut(|m| m.request_focus(text_id));
            return true;
        }
    }
    false
}

fn intercept_editor_keys(ui: &Ui, popup_open: bool) -> (bool, bool, bool, bool, bool, bool) {
    ui.ctx().input_mut(|i| {
        let ctrl_space =
            i.consume_key(Modifiers::CTRL, Key::Space) || i.consume_key(Modifiers::ALT, Key::Space);
        let tab = i.consume_key(Modifiers::NONE, Key::Tab);
        let enter = i.consume_key(Modifiers::NONE, Key::Enter);
        let (up, down, esc) = if popup_open {
            (
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::Escape),
            )
        } else {
            (false, false, false)
        };
        (ctrl_space, up, down, esc, tab, enter)
    })
}

fn draw_line_gutter(
    ui: &mut Ui,
    source: &str,
    font_id: &FontId,
    error_line: Option<usize>,
    active_line: usize,
    has_focus: bool,
    probe_rt: Option<&LiveProbeRuntime>,
) -> Rect {
    let line_count = source.split('\n').count().max(1);
    let digits = line_count.to_string().len().max(3);
    let mut gutter_job = LayoutJob::default();
    for line_no in 1..=line_count {
        let is_err = error_line == Some(line_no);
        let is_cur = has_focus && active_line == line_no;
        let probe = probe_rt.and_then(|rt| rt.readout_for_line(line_no));
        let num_color = if is_err {
            Color32::from_rgb(255, 136, 136)
        } else if is_cur {
            Color32::from_rgb(186, 210, 236)
        } else {
            Color32::from_rgb(104, 114, 128)
        };
        let bg = if is_err {
            Color32::from_rgb(92, 28, 32)
        } else if is_cur {
            Color32::from_rgb(30, 36, 46)
        } else {
            Color32::TRANSPARENT
        };

        let (mark, mark_color) = if is_err {
            ("●", Color32::from_rgb(255, 108, 114))
        } else if let Some(r) = probe {
            let glow = r.activity.clamp(0.0, 1.0);
            let c = if r.clipped {
                Color32::from_rgb(248, 92, 98)
            } else if r.spec.kind == ProbeKind::Mod {
                lerp_color(
                    Color32::from_rgb(82, 74, 44),
                    Color32::from_rgb(248, 202, 86),
                    glow,
                )
            } else {
                lerp_color(
                    Color32::from_rgb(44, 78, 72),
                    Color32::from_rgb(88, 236, 188),
                    glow,
                )
            };
            ("●", c)
        } else {
            (" ", num_color)
        };

        gutter_job.append(
            mark,
            0.0,
            TextFormat {
                font_id: font_id.clone(),
                color: mark_color,
                background: bg,
                ..Default::default()
            },
        );
        let suffix = if line_no == line_count {
            format!("{line_no:>digits$}")
        } else {
            format!("{line_no:>digits$}\n")
        };
        gutter_job.append(
            &suffix,
            0.0,
            TextFormat {
                font_id: font_id.clone(),
                color: num_color,
                background: bg,
                ..Default::default()
            },
        );
    }
    ui.label(gutter_job).rect
}

#[expect(clippy::too_many_arguments, reason = "inline live code overlay pass")]
fn draw_live_code_overlays(
    ui: &mut Ui,
    source: &str,
    galley: &egui::Galley,
    galley_pos: Pos2,
    id_salt: u64,
    active_line: usize,
    live: Option<&LiveEditorContext<'_>>,
    state: &mut EditorState,
    hovered_probe: &mut Option<(Pos2, usize)>,
    toggle_pin_line: &mut Option<usize>,
    inline_source_edit: &mut Option<(usize, usize, String)>,
    over_inline_widget: &mut bool,
    control_actions: &mut Vec<ControlAction>,
) {
    let clip = ui.clip_rect();
    let alt_held = ui.input(|i| i.modifiers.alt);
    let dragging_alt = state
        .arg_drag
        .as_ref()
        .is_some_and(|d| d.key.starts_with("alt:"));
    let cached_locals = cached_local_numeric_args(source, state);

    for (row_idx, row) in galley.rows.iter().enumerate() {
        let line_no = row_idx + 1;
        let row_top = galley_pos.y + row.rect.min.y;
        let row_bottom = galley_pos.y + row.rect.max.y;
        if row_bottom < clip.top() - 4.0 || row_top > clip.bottom() + 4.0 {
            continue;
        }
        let mut cursor_x = galley_pos.x + row.rect.max.x + 14.0;
        let row_h = (row_bottom - row_top).max(14.0);
        let pill_h = (row_h - 1.0).clamp(13.0, 16.0);
        let pill_y = row_top + (row_h - pill_h) * 0.5;

        // 0. Only inspect line literals when Alt/Option is held, active Alt-drag, or on active line.
        let need_line_literals = alt_held || dragging_alt || line_no == active_line;
        let line_literals = if need_line_literals {
            inspect_line_literals(source, line_no)
        } else {
            Vec::new()
        };
        if (alt_held || dragging_alt) && !line_literals.is_empty() {
            draw_inline_literal_underlines(
                ui,
                source,
                galley,
                galley_pos,
                id_salt,
                line_no,
                alt_held,
                &line_literals,
                state,
                inline_source_edit,
                over_inline_widget,
            );
        }

        let drew_primary_pill = live.is_some_and(|lv| {
            draw_primary_live_pill(
                ui,
                id_salt,
                line_no,
                &mut cursor_x,
                pill_y,
                pill_h,
                clip.right(),
                lv,
                &state.pinned_probe_lines,
                hovered_probe,
                toggle_pin_line,
                over_inline_widget,
                control_actions,
            )
        });

        // 4. Always-visible inline scrubber pill on `local CONST = <num>` lines (from cache)!
        if !drew_primary_pill {
            if let Some((_, arg)) = cached_locals.iter().find(|(ln, _)| *ln == line_no) {
                draw_inline_literal_chip(
                    ui,
                    id_salt,
                    line_no,
                    0,
                    &mut cursor_x,
                    pill_y,
                    pill_h,
                    clip.right(),
                    arg,
                    true,
                    state,
                    inline_source_edit,
                    over_inline_widget,
                );
                continue;
            }
        }

        // 5. On the active cursor line, show compact inline REPL pills for editable args on this line!
        if line_no == active_line && !line_literals.is_empty() {
            for (idx, arg) in line_literals.iter().enumerate() {
                if cursor_x + 48.0 > clip.right() {
                    break;
                }
                draw_inline_literal_chip(
                    ui,
                    id_salt,
                    line_no,
                    idx,
                    &mut cursor_x,
                    pill_y,
                    pill_h,
                    clip.right(),
                    arg,
                    false,
                    state,
                    inline_source_edit,
                    over_inline_widget,
                );
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "primary param/preset/probe inline pill"
)]
fn draw_primary_live_pill(
    ui: &mut Ui,
    id_salt: u64,
    line_no: usize,
    cursor_x: &mut f32,
    pill_y: f32,
    pill_h: f32,
    clip_right: f32,
    lv: &LiveEditorContext<'_>,
    pinned_lines: &[usize],
    hovered_probe: &mut Option<(Pos2, usize)>,
    toggle_pin_line: &mut Option<usize>,
    over_inline_widget: &mut bool,
    control_actions: &mut Vec<ControlAction>,
) -> bool {
    if let (Some(annot), Some(effect)) = (lv.runtime.param_for_line(line_no), lv.effect) {
        if let Some(p_idx) = effect
            .plugin
            .params
            .iter()
            .position(|p| p.id == annot.param_id)
        {
            let param = &effect.plugin.params[p_idx];
            let val = effect.values.get(p_idx).copied().unwrap_or(param.default);
            draw_inline_param_control(
                ui,
                id_salt,
                line_no,
                p_idx,
                *cursor_x,
                pill_y,
                pill_h,
                param,
                val,
                control_actions,
            );
            *cursor_x += match &param.kind {
                Kind::Number => 156.0,
                Kind::Toggle => 82.0,
                Kind::Choice(_) => 124.0,
            };
            return true;
        }
    }

    if let (Some(annot), Some(effect)) = (lv.runtime.preset_for_line(line_no), lv.effect) {
        if let Some(preset_idx) = effect
            .plugin
            .presets
            .iter()
            .position(|p| p.name == annot.name)
        {
            let preset = &effect.plugin.presets[preset_idx];
            let is_active = !preset.values.is_empty()
                && preset.values.iter().all(|&(idx, target)| {
                    effect
                        .values
                        .get(idx)
                        .is_some_and(|&v| (v - target).abs() <= 1e-3)
                });
            draw_inline_preset_button(
                ui,
                id_salt,
                line_no,
                preset_idx,
                &preset.name,
                is_active,
                *cursor_x,
                pill_y,
                pill_h,
                control_actions,
            );
            return true;
        }
    }

    if let Some(readout) = lv.runtime.readout_for_line(line_no) {
        let is_pinned = pinned_lines.contains(&line_no);
        let pill_w = 132.0;
        let pill_rect =
            Rect::from_min_size(Pos2::new(*cursor_x, pill_y), Vec2::new(pill_w, pill_h));
        if pill_rect.left() <= clip_right + 2.0 {
            let resp = ui.interact(
                pill_rect,
                Id::new(("live_probe_pill", id_salt, line_no)),
                Sense::click(),
            );
            if resp.hovered() {
                *over_inline_widget = true;
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                *hovered_probe =
                    Some((Pos2::new(pill_rect.right() + 8.0, pill_rect.top()), line_no));
            }
            if resp.clicked() {
                *toggle_pin_line = Some(line_no);
            }
            paint_inline_probe_pill(ui.painter(), pill_rect, readout, is_pinned, resp.hovered());
            *cursor_x += pill_w + 8.0;
        }
        return true;
    }

    false
}

#[expect(
    clippy::too_many_arguments,
    reason = "inline code literal underlines + Alt-scrub"
)]
fn draw_inline_literal_underlines(
    ui: &mut Ui,
    source: &str,
    galley: &egui::Galley,
    galley_pos: Pos2,
    id_salt: u64,
    line_no: usize,
    alt_held: bool,
    literals: &[CallArg],
    state: &mut EditorState,
    inline_source_edit: &mut Option<(usize, usize, String)>,
    over_inline_widget: &mut bool,
) {
    for (idx, arg) in literals.iter().enumerate() {
        let drag_id = Id::new(("alt_lit_scrub", id_salt, line_no, idx));
        let is_dragged = ui.ctx().is_being_dragged(drag_id);
        if !alt_held && !is_dragged {
            continue;
        }
        let start_char = source[..arg.val_start].chars().count();
        let end_char = source[..arg.val_end].chars().count();
        let r0 = galley.pos_from_ccursor(CCursor::new(start_char));
        let r1 = galley.pos_from_ccursor(CCursor::new(end_char));
        if (r0.min.y - r1.min.y).abs() > 2.0 {
            continue;
        }
        let lit_rect = Rect::from_min_max(
            Pos2::new(galley_pos.x + r0.min.x, galley_pos.y + r0.min.y),
            Pos2::new(
                galley_pos.x + r1.max.x.max(r0.min.x + 8.0),
                galley_pos.y + r0.max.y,
            ),
        );
        let accent = match arg.value {
            CallArgValue::Number { .. } => Color32::from_rgba_unmultiplied(84, 214, 178, 150),
            CallArgValue::Enum { .. } => Color32::from_rgba_unmultiplied(245, 200, 96, 155),
            CallArgValue::Bool(_) => Color32::from_rgba_unmultiplied(112, 224, 168, 150),
            CallArgValue::Expr(_) => continue,
        };
        ui.painter().rect_stroke(
            lit_rect.expand(1.0),
            2.0,
            Stroke::new(0.8_f32, accent),
            egui::StrokeKind::Inside,
        );

        handle_alt_literal_interaction(
            ui,
            lit_rect,
            drag_id,
            id_salt,
            line_no,
            idx,
            arg,
            state,
            inline_source_edit,
            over_inline_widget,
        );
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Alt-drag/click on inline code literal"
)]
fn handle_alt_literal_interaction(
    ui: &mut Ui,
    lit_rect: Rect,
    drag_id: Id,
    id_salt: u64,
    line_no: usize,
    idx: usize,
    arg: &CallArg,
    state: &mut EditorState,
    inline_source_edit: &mut Option<(usize, usize, String)>,
    over_inline_widget: &mut bool,
) {
    let resp = ui.interact(lit_rect.expand(1.5), drag_id, Sense::click_and_drag());
    if resp.hovered() || resp.dragged() {
        *over_inline_widget = true;
        let painter = ui.painter();
        painter.rect_filled(
            lit_rect.expand(1.5),
            2.5,
            Color32::from_rgba_unmultiplied(64, 186, 158, 36),
        );
        painter.rect_stroke(
            lit_rect.expand(1.5),
            2.5,
            Stroke::new(1.0_f32, Color32::from_rgb(96, 232, 190)),
            egui::StrokeKind::Inside,
        );
    }

    match &arg.value {
        CallArgValue::Number {
            value,
            min,
            max,
            step,
            integer,
        } => {
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            let accum_key = format!("alt:{id_salt}:{line_no}:{idx}");
            if let Some(formatted) = step_number_drag(
                ui, &resp, accum_key, *value, *min, *max, *step, *integer, None, state,
            ) {
                *inline_source_edit = Some((arg.val_start, arg.val_end, formatted));
            }
        }
        CallArgValue::Enum {
            current,
            options,
            quote,
        } => {
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.clicked() && !options.is_empty() {
                let cur_i = options.iter().position(|(o, _)| o == current).unwrap_or(0);
                let next_opt = options[(cur_i + 1) % options.len()].0;
                *inline_source_edit = Some((
                    arg.val_start,
                    arg.val_end,
                    format!("{quote}{next_opt}{quote}"),
                ));
            }
        }
        CallArgValue::Bool(val) => {
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.clicked() {
                *inline_source_edit = Some((
                    arg.val_start,
                    arg.val_end,
                    if *val { "false" } else { "true" }.to_string(),
                ));
            }
        }
        CallArgValue::Expr(_) => {}
    }
}

#[expect(clippy::too_many_arguments, reason = "shared horizontal drag scrubber")]
fn step_number_drag(
    ui: &Ui,
    resp: &egui::Response,
    accum_key: String,
    value: f64,
    min: f64,
    max: f64,
    step: f64,
    integer: bool,
    anchor_x: Option<f32>,
    state: &mut EditorState,
) -> Option<String> {
    if resp.drag_started() {
        let decimals = drag_decimals_for_step(step, integer);
        let init_text = format_lua_number_fixed(value, decimals);
        state.arg_drag = Some(ArgDragState {
            key: accum_key.clone(),
            value,
            decimals,
            anchor_x,
            last_text: init_text,
        });
    }
    if resp.dragged() {
        let dx = f64::from(resp.drag_delta().x);
        if dx.abs() > 0.0 {
            let fine = ui.input(|i| i.modifiers.shift);
            if let Some(d) = state.arg_drag.as_mut().filter(|d| d.key == accum_key) {
                let next =
                    (d.value + dx * step * 0.45 * if fine { 0.2 } else { 1.0 }).clamp(min, max);
                d.value = next;
                let formatted = format_lua_number_fixed(next, d.decimals);
                if formatted != d.last_text {
                    d.last_text.clone_from(&formatted);
                    return Some(formatted);
                }
            } else {
                let decimals = drag_decimals_for_step(step, integer);
                let next =
                    (value + dx * step * 0.45 * if fine { 0.2 } else { 1.0 }).clamp(min, max);
                let formatted = format_lua_number_fixed(next, decimals);
                state.arg_drag = Some(ArgDragState {
                    key: accum_key,
                    value: next,
                    decimals,
                    anchor_x,
                    last_text: formatted.clone(),
                });
                return Some(formatted);
            }
        }
    } else if resp.drag_stopped() {
        if let Some(done) = state.arg_drag.take() {
            let clean = format_lua_number(done.value, integer);
            if clean != done.last_text {
                return Some(clean);
            }
        }
    }
    None
}

#[expect(
    clippy::too_many_arguments,
    reason = "inline REPL literal chip on code row"
)]
fn draw_inline_literal_chip(
    ui: &mut Ui,
    id_salt: u64,
    line_no: usize,
    idx: usize,
    cursor_x: &mut f32,
    pill_y: f32,
    pill_h: f32,
    clip_right: f32,
    arg: &CallArg,
    is_local_slider: bool,
    state: &mut EditorState,
    inline_source_edit: &mut Option<(usize, usize, String)>,
    over_inline_widget: &mut bool,
) {
    match &arg.value {
        CallArgValue::Number {
            value,
            min,
            max,
            step,
            integer,
        } => {
            draw_inline_num_chip(
                ui,
                id_salt,
                line_no,
                idx,
                cursor_x,
                pill_y,
                pill_h,
                clip_right,
                arg,
                *value,
                *min,
                *max,
                *step,
                *integer,
                is_local_slider,
                state,
                inline_source_edit,
                over_inline_widget,
            );
        }
        CallArgValue::Enum {
            current,
            options,
            quote,
        } => {
            draw_inline_enum_chip(
                ui,
                id_salt,
                line_no,
                idx,
                cursor_x,
                pill_y,
                pill_h,
                clip_right,
                arg,
                current,
                options,
                *quote,
                inline_source_edit,
                over_inline_widget,
            );
        }
        CallArgValue::Bool(val) => {
            draw_inline_bool_chip(
                ui,
                id_salt,
                line_no,
                idx,
                cursor_x,
                pill_y,
                pill_h,
                clip_right,
                arg,
                *val,
                inline_source_edit,
                over_inline_widget,
            );
        }
        CallArgValue::Expr(_) => {}
    }
}

#[expect(clippy::too_many_arguments, reason = "inline numeric scrub pill")]
fn draw_inline_num_chip(
    ui: &mut Ui,
    id_salt: u64,
    line_no: usize,
    idx: usize,
    cursor_x: &mut f32,
    pill_y: f32,
    pill_h: f32,
    clip_right: f32,
    arg: &CallArg,
    value: f64,
    min: f64,
    max: f64,
    step: f64,
    integer: bool,
    is_local_slider: bool,
    state: &mut EditorState,
    inline_source_edit: &mut Option<(usize, usize, String)>,
    over_inline_widget: &mut bool,
) {
    let accum_key = format!("inline:{id_salt}:{line_no}:{idx}");
    let active_drag = state.arg_drag.as_ref().filter(|d| d.key == accum_key);
    let display = if let Some(d) = active_drag {
        format_lua_number_fixed(value, d.decimals)
    } else {
        format_lua_number(value, integer)
    };
    let label = if is_local_slider {
        display
    } else {
        format!("{}: {display}", arg.key)
    };
    let pill_w = if is_local_slider {
        114.0
    } else {
        (label.chars().count() as f32 * 6.0 + 16.0).clamp(58.0, 128.0)
    };
    // Keep the slider pinned at the exact X coordinate where the drag began so digit-width changes
    // never hop the slider out from under the mouse cursor.
    let pill_x = active_drag.and_then(|d| d.anchor_x).unwrap_or(*cursor_x);
    let rect = Rect::from_min_size(Pos2::new(pill_x, pill_y), Vec2::new(pill_w, pill_h));
    if rect.right() > clip_right + 2.0 {
        return;
    }
    let resp = ui.interact(
        rect,
        Id::new(("inline_repl_num", id_salt, line_no, idx)),
        Sense::click_and_drag(),
    );
    let active = resp.hovered() || resp.dragged();
    if active {
        *over_inline_widget = true;
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    let painter = ui.painter();
    painter.rect_filled(
        rect,
        3.0,
        if resp.dragged() {
            Color32::from_rgb(26, 52, 58)
        } else if resp.hovered() {
            Color32::from_rgb(22, 34, 44)
        } else {
            Color32::from_rgb(17, 23, 31)
        },
    );
    painter.rect_stroke(
        rect,
        3.0,
        Stroke::new(
            if active { 1.1_f32 } else { 0.8_f32 },
            if active {
                Color32::from_rgb(96, 232, 190)
            } else {
                Color32::from_rgb(48, 86, 98)
            },
        ),
        egui::StrokeKind::Inside,
    );
    let norm = if max > min {
        ((value - min) / (max - min)).clamp(0.0, 1.0) as f32
    } else {
        0.5
    };
    if is_local_slider {
        let track = Rect::from_min_max(
            Pos2::new(rect.left() + 4.0, rect.top() + 3.0),
            Pos2::new(rect.right() - 48.0, rect.bottom() - 3.0),
        );
        painter.rect_filled(track, 2.0, Color32::from_rgb(26, 32, 42));
        let fill_w = (track.width() * norm).max(2.0);
        painter.rect_filled(
            Rect::from_min_max(track.min, Pos2::new(track.left() + fill_w, track.max.y)),
            2.0,
            Color32::from_rgb(66, 178, 152),
        );
        painter.text(
            Pos2::new(rect.right() - 4.0, rect.center().y),
            Align2::RIGHT_CENTER,
            &label,
            FontId::monospace(9.5),
            Color32::from_rgb(196, 236, 224),
        );
    } else {
        let bar = Rect::from_min_max(
            Pos2::new(rect.left() + 2.0, rect.bottom() - 2.0),
            Pos2::new(
                rect.left() + 2.0 + (rect.width() - 4.0) * norm,
                rect.bottom() - 0.8,
            ),
        );
        painter.rect_filled(bar, 1.0, Color32::from_rgb(76, 206, 172));
        painter.text(
            rect.center() - Vec2::new(0.0, 0.5),
            Align2::CENTER_CENTER,
            &label,
            FontId::monospace(9.5),
            Color32::from_rgb(196, 236, 224),
        );
    }

    if let Some(formatted) = step_number_drag(
        ui,
        &resp,
        accum_key,
        value,
        min,
        max,
        step,
        integer,
        Some(pill_x),
        state,
    ) {
        *inline_source_edit = Some((arg.val_start, arg.val_end, formatted));
    }
    resp.on_hover_text(format!(
        "{} = {value} · Drag horizontally to scrub (Shift = fine)",
        arg.key
    ));
    *cursor_x += pill_w + 5.0;
}

#[expect(clippy::too_many_arguments, reason = "inline enum cycle/pick pill")]
fn draw_inline_enum_chip(
    ui: &mut Ui,
    id_salt: u64,
    line_no: usize,
    idx: usize,
    cursor_x: &mut f32,
    pill_y: f32,
    pill_h: f32,
    clip_right: f32,
    arg: &CallArg,
    current: &str,
    options: &[(&'static str, &'static str)],
    quote: char,
    inline_source_edit: &mut Option<(usize, usize, String)>,
    over_inline_widget: &mut bool,
) {
    let label = format!("{}: {current}", arg.key);
    let pill_w = (label.chars().count() as f32 * 6.0 + 14.0).clamp(60.0, 128.0);
    let rect = Rect::from_min_size(Pos2::new(*cursor_x, pill_y), Vec2::new(pill_w, pill_h));
    if rect.right() > clip_right + 2.0 {
        return;
    }
    let resp = ui.interact(
        rect,
        Id::new(("inline_repl_enum", id_salt, line_no, idx)),
        Sense::click(),
    );
    if resp.hovered() {
        *over_inline_widget = true;
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, Color32::from_rgb(24, 24, 30));
    painter.rect_stroke(
        rect,
        3.0,
        Stroke::new(
            if resp.hovered() { 1.1_f32 } else { 0.8_f32 },
            if resp.hovered() {
                Color32::from_rgb(248, 212, 118)
            } else {
                Color32::from_rgb(112, 94, 52)
            },
        ),
        egui::StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        &label,
        FontId::monospace(9.5),
        Color32::from_rgb(245, 208, 118),
    );
    if resp.clicked() && !options.is_empty() {
        let cur_i = options.iter().position(|(o, _)| *o == current).unwrap_or(0);
        let next_opt = options[(cur_i + 1) % options.len()].0;
        *inline_source_edit = Some((
            arg.val_start,
            arg.val_end,
            format!("{quote}{next_opt}{quote}"),
        ));
    }
    resp.context_menu(|ui| {
        for &(opt, doc) in options {
            if ui
                .selectable_label(opt == current, RichText::new(opt).monospace().small())
                .on_hover_text(doc)
                .clicked()
            {
                *inline_source_edit =
                    Some((arg.val_start, arg.val_end, format!("{quote}{opt}{quote}")));
                ui.close_menu();
            }
        }
    });
    resp.on_hover_text(format!(
        "{} = \"{current}\" · Click to cycle · Right-click to pick",
        arg.key
    ));
    *cursor_x += pill_w + 5.0;
}

#[expect(clippy::too_many_arguments, reason = "inline bool toggle pill")]
fn draw_inline_bool_chip(
    ui: &mut Ui,
    id_salt: u64,
    line_no: usize,
    idx: usize,
    cursor_x: &mut f32,
    pill_y: f32,
    pill_h: f32,
    clip_right: f32,
    arg: &CallArg,
    val: bool,
    inline_source_edit: &mut Option<(usize, usize, String)>,
    over_inline_widget: &mut bool,
) {
    let label = format!("{}: {val}", arg.key);
    let pill_w = (label.chars().count() as f32 * 6.0 + 14.0).clamp(58.0, 110.0);
    let rect = Rect::from_min_size(Pos2::new(*cursor_x, pill_y), Vec2::new(pill_w, pill_h));
    if rect.right() > clip_right + 2.0 {
        return;
    }
    let resp = ui.interact(
        rect,
        Id::new(("inline_repl_bool", id_salt, line_no, idx)),
        Sense::click(),
    );
    if resp.hovered() {
        *over_inline_widget = true;
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let painter = ui.painter();
    painter.rect_filled(
        rect,
        3.0,
        if val {
            Color32::from_rgb(24, 56, 48)
        } else {
            Color32::from_rgb(20, 24, 32)
        },
    );
    painter.rect_stroke(
        rect,
        3.0,
        Stroke::new(
            0.9_f32,
            if val {
                Color32::from_rgb(84, 212, 168)
            } else {
                Color32::from_rgb(64, 72, 86)
            },
        ),
        egui::StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        &label,
        FontId::monospace(9.5),
        if val {
            Color32::from_rgb(186, 246, 224)
        } else {
            Color32::from_rgb(164, 174, 188)
        },
    );
    if resp.clicked() {
        *inline_source_edit = Some((
            arg.val_start,
            arg.val_end,
            if val { "false" } else { "true" }.to_string(),
        ));
    }
    resp.on_hover_text(format!("Click to toggle `{}`", arg.key));
    *cursor_x += pill_w + 5.0;
}

#[expect(
    clippy::too_many_arguments,
    reason = "inline interactive param control"
)]
fn draw_inline_param_control(
    ui: &mut Ui,
    id_salt: u64,
    line_no: usize,
    param_idx: usize,
    x: f32,
    y: f32,
    h: f32,
    param: &Param,
    value: f32,
    control_actions: &mut Vec<ControlAction>,
) {
    let pill_w = match &param.kind {
        Kind::Number => 148.0,
        Kind::Toggle => 74.0,
        Kind::Choice(_) => 116.0,
    };
    let rect = Rect::from_min_size(Pos2::new(x, y), Vec2::new(pill_w, h));
    if rect.left() > ui.clip_rect().right() + 2.0 {
        return;
    }

    let id = Id::new(("live_param_ctrl", id_salt, line_no));
    let sense = match &param.kind {
        Kind::Number => Sense::click_and_drag(),
        Kind::Toggle | Kind::Choice(_) => Sense::click(),
    };
    let resp = ui.interact(rect, id, sense);
    let active = resp.hovered() || resp.dragged();

    let border = if active {
        Color32::from_rgb(96, 232, 190)
    } else {
        Color32::from_rgb(48, 86, 98)
    };
    let bg = if resp.dragged() {
        Color32::from_rgb(24, 44, 52)
    } else if resp.hovered() {
        Color32::from_rgb(22, 34, 44)
    } else {
        Color32::from_rgb(18, 25, 33)
    };

    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, bg);
    painter.rect_stroke(
        rect,
        3.0,
        Stroke::new(if active { 1.1_f32 } else { 0.8_f32 }, border),
        egui::StrokeKind::Inside,
    );

    match &param.kind {
        Kind::Number => {
            draw_inline_number_slider(
                ui,
                rect,
                resp,
                active,
                param_idx,
                param,
                value,
                control_actions,
            );
        }
        Kind::Toggle => {
            draw_inline_toggle(
                ui,
                rect,
                resp,
                active,
                param_idx,
                param,
                value,
                control_actions,
            );
        }
        Kind::Choice(options) => {
            draw_inline_choice(
                ui,
                rect,
                resp,
                active,
                param_idx,
                param,
                options,
                value,
                control_actions,
            );
        }
    }
}

#[expect(clippy::too_many_arguments, reason = "inline slider interaction")]
fn draw_inline_number_slider(
    ui: &Ui,
    rect: Rect,
    resp: egui::Response,
    active: bool,
    param_idx: usize,
    param: &Param,
    value: f32,
    control_actions: &mut Vec<ControlAction>,
) {
    if active {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    let bar_rect = Rect::from_min_size(
        Pos2::new(rect.left() + 6.0, rect.center().y - 2.0),
        Vec2::new(62.0, 4.0),
    );
    let span = (param.max - param.min).max(1e-6);
    if resp.double_clicked() {
        control_actions.push(ControlAction::SetParam {
            param: param_idx,
            value: param.default,
        });
    } else if resp.dragged() {
        let speed = if ui.ctx().input(|i| i.modifiers.shift) {
            0.25
        } else {
            1.0
        };
        let delta = (resp.drag_delta().x / bar_rect.width()) * span * speed;
        let next = (value + delta).clamp(param.min, param.max);
        control_actions.push(ControlAction::SetParam {
            param: param_idx,
            value: next,
        });
    } else if resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            if pos.x <= bar_rect.right() + 4.0 {
                let t = ((pos.x - bar_rect.left()) / bar_rect.width()).clamp(0.0, 1.0);
                control_actions.push(ControlAction::SetParam {
                    param: param_idx,
                    value: param.min + t * span,
                });
            }
        }
    }

    let painter = ui.painter();
    let norm = ((value - param.min) / span).clamp(0.0, 1.0);
    painter.rect_filled(bar_rect, 2.0, Color32::from_rgb(36, 46, 58));
    let fill_w = (bar_rect.width() * norm).max(2.0);
    let fill_rect = Rect::from_min_size(bar_rect.min, Vec2::new(fill_w, 4.0));
    painter.rect_filled(fill_rect, 2.0, Color32::from_rgb(86, 212, 176));
    let thumb_x = bar_rect.left() + bar_rect.width() * norm;
    painter.circle_filled(
        Pos2::new(thumb_x, bar_rect.center().y),
        if active { 4.2 } else { 3.2 },
        if active {
            Color32::from_rgb(176, 248, 224)
        } else {
            Color32::from_rgb(122, 232, 198)
        },
    );
    painter.text(
        Pos2::new(rect.right() - 5.0, rect.center().y),
        Align2::RIGHT_CENTER,
        param.readout(value),
        FontId::monospace(10.0),
        Color32::from_rgb(184, 238, 220),
    );
    let help_suffix = if param.help.is_empty() {
        String::new()
    } else {
        format!("\n{}", param.help)
    };
    resp.on_hover_text(format!(
        "{}: {}  ({}..{}){help_suffix}\nDrag to adjust (Shift = fine) · Double-click to reset",
        param.name,
        param.readout(value),
        param.readout(param.min),
        param.readout(param.max),
    ));
}

#[expect(clippy::too_many_arguments, reason = "inline toggle interaction")]
fn draw_inline_toggle(
    ui: &Ui,
    rect: Rect,
    resp: egui::Response,
    active: bool,
    param_idx: usize,
    param: &Param,
    value: f32,
    control_actions: &mut Vec<ControlAction>,
) {
    if active {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let on = value >= 0.5;
    if resp.clicked() {
        control_actions.push(ControlAction::SetParam {
            param: param_idx,
            value: if on { 0.0 } else { 1.0 },
        });
    }
    let (dot, txt, col) = if on {
        (
            Color32::from_rgb(88, 232, 178),
            "ON",
            Color32::from_rgb(166, 244, 212),
        )
    } else {
        (
            Color32::from_rgb(92, 102, 116),
            "OFF",
            Color32::from_rgb(142, 152, 166),
        )
    };
    let painter = ui.painter();
    painter.circle_filled(Pos2::new(rect.left() + 10.0, rect.center().y), 3.3, dot);
    painter.text(
        Pos2::new(rect.left() + 19.0, rect.center().y),
        Align2::LEFT_CENTER,
        txt,
        FontId::monospace(10.0),
        col,
    );
    resp.on_hover_text(format!("{}: click to toggle", param.name));
}

#[expect(clippy::too_many_arguments, reason = "inline choice interaction")]
fn draw_inline_choice(
    ui: &Ui,
    rect: Rect,
    resp: egui::Response,
    active: bool,
    param_idx: usize,
    param: &Param,
    options: &[(String, f32)],
    value: f32,
    control_actions: &mut Vec<ControlAction>,
) {
    if active {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.clicked() && !options.is_empty() {
        let cur_idx = options
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| (a.1 - value).abs().total_cmp(&(b.1 - value).abs()))
            .map_or(0, |(i, _)| i);
        let next_idx = (cur_idx + 1) % options.len();
        control_actions.push(ControlAction::SetParam {
            param: param_idx,
            value: options[next_idx].1,
        });
    }
    let painter = ui.painter();
    painter.text(
        Pos2::new(rect.left() + 6.0, rect.center().y),
        Align2::LEFT_CENTER,
        param.readout(value),
        FontId::monospace(10.0),
        Color32::from_rgb(164, 214, 244),
    );
    painter.text(
        Pos2::new(rect.right() - 5.0, rect.center().y),
        Align2::RIGHT_CENTER,
        "»",
        FontId::monospace(10.0),
        Color32::from_rgb(122, 158, 184),
    );
    let resp = resp.on_hover_text(format!(
        "{}: click to cycle (right-click to pick)",
        param.name
    ));
    resp.context_menu(|ui| {
        for (name, opt_val) in options {
            let selected = (opt_val - value).abs() <= 1e-4;
            if ui.selectable_label(selected, name).clicked() {
                control_actions.push(ControlAction::SetParam {
                    param: param_idx,
                    value: *opt_val,
                });
                ui.close_menu();
            }
        }
    });
}

#[expect(clippy::too_many_arguments, reason = "inline preset audition pill")]
fn draw_inline_preset_button(
    ui: &mut Ui,
    id_salt: u64,
    line_no: usize,
    preset_idx: usize,
    preset_name: &str,
    is_active: bool,
    x: f32,
    y: f32,
    h: f32,
    control_actions: &mut Vec<ControlAction>,
) {
    let pill_w = 68.0;
    let rect = Rect::from_min_size(Pos2::new(x, y), Vec2::new(pill_w, h));
    if rect.left() > ui.clip_rect().right() + 2.0 {
        return;
    }
    let resp = ui.interact(
        rect,
        Id::new(("live_preset_btn", id_salt, line_no)),
        Sense::click(),
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.clicked() {
        control_actions.push(ControlAction::ApplyPreset(preset_idx));
    }

    let (bg, border, text_col, label) = if is_active {
        (
            Color32::from_rgb(24, 58, 52),
            Color32::from_rgb(86, 224, 180),
            Color32::from_rgb(154, 244, 214),
            "● Active",
        )
    } else if resp.hovered() {
        (
            Color32::from_rgb(26, 40, 48),
            Color32::from_rgb(92, 186, 166),
            Color32::from_rgb(186, 236, 222),
            "▶ Apply",
        )
    } else {
        (
            Color32::from_rgb(18, 24, 32),
            Color32::from_rgb(48, 64, 78),
            Color32::from_rgb(142, 166, 182),
            "▶ Apply",
        )
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, bg);
    painter.rect_stroke(
        rect,
        3.0,
        Stroke::new(0.9_f32, border),
        egui::StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::monospace(9.5),
        text_col,
    );
    resp.on_hover_text(format!("Apply preset \"{preset_name}\""));
}

fn paint_inline_probe_pill(
    painter: &egui::Painter,
    rect: Rect,
    readout: &ProbeReadout,
    is_pinned: bool,
    hovered: bool,
) {
    let border = if readout.clipped {
        Color32::from_rgb(240, 82, 88)
    } else if is_pinned || hovered {
        Color32::from_rgb(96, 232, 190)
    } else if readout.spec.kind == ProbeKind::Mod {
        lerp_color(
            Color32::from_rgb(56, 52, 38),
            Color32::from_rgb(186, 152, 66),
            readout.activity,
        )
    } else {
        lerp_color(
            Color32::from_rgb(38, 52, 54),
            Color32::from_rgb(66, 166, 138),
            readout.activity,
        )
    };
    painter.rect_filled(rect, 3.0, Color32::from_rgb(15, 19, 25));
    painter.rect_stroke(
        rect,
        3.0,
        Stroke::new(
            if is_pinned || hovered {
                1.1_f32
            } else {
                0.8_f32
            },
            border,
        ),
        egui::StrokeKind::Inside,
    );

    let wave_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 4.0, rect.top() + 2.0),
        Pos2::new(rect.left() + 72.0, rect.bottom() - 2.0),
    );
    paint_probe_waveform(painter, wave_rect, readout, 1.15);

    // Subtle divider between waveform and numeric/meter readout.
    let div_x = wave_rect.right() + 3.0;
    painter.line_segment(
        [
            Pos2::new(div_x, rect.top() + 2.0),
            Pos2::new(div_x, rect.bottom() - 2.0),
        ],
        Stroke::new(0.8_f32, Color32::from_rgb(36, 42, 52)),
    );

    match readout.spec.kind {
        ProbeKind::Audio => {
            let db = if readout.rms > 1e-5 {
                20.0 * readout.rms.log10()
            } else {
                -96.0
            };
            let norm = ((db + 54.0) / 54.0).clamp(0.0, 1.0);
            let bar_bg = Rect::from_min_max(
                Pos2::new(div_x + 3.0, rect.bottom() - 3.5),
                Pos2::new(rect.right() - 4.0, rect.bottom() - 1.5),
            );
            painter.rect_filled(bar_bg, 1.0, Color32::from_rgb(30, 36, 46));
            if norm > 0.01 {
                let bar_fill = Rect::from_min_max(
                    bar_bg.min,
                    Pos2::new(bar_bg.left() + bar_bg.width() * norm, bar_bg.max.y),
                );
                let fill_col = if readout.clipped {
                    Color32::from_rgb(246, 86, 92)
                } else {
                    Color32::from_rgb(82, 224, 178)
                };
                painter.rect_filled(bar_fill, 1.0, fill_col);
            }
            let (txt, col) = if readout.clipped {
                ("CLIP".to_string(), Color32::from_rgb(252, 118, 124))
            } else if db <= -60.0 {
                ("idle".to_string(), Color32::from_rgb(92, 102, 116))
            } else {
                (format!("{db:+.0}dB"), Color32::from_rgb(176, 232, 214))
            };
            painter.text(
                Pos2::new(rect.right() - 4.0, rect.center().y - 1.0),
                Align2::RIGHT_CENTER,
                txt,
                FontId::monospace(9.5),
                col,
            );
        }
        ProbeKind::Mod => {
            let txt = if readout.has_data {
                format_probe_scalar(readout.last)
            } else {
                "—".to_string()
            };
            painter.text(
                Pos2::new(rect.right() - 4.0, rect.center().y),
                Align2::RIGHT_CENTER,
                txt,
                FontId::monospace(9.5),
                Color32::from_rgb(245, 206, 108),
            );
        }
    }
}

fn paint_probe_waveform(
    painter: &egui::Painter,
    rect: Rect,
    readout: &ProbeReadout,
    stroke_w: f32,
) {
    let mid_y = rect.center().y;
    painter.line_segment(
        [
            Pos2::new(rect.left(), mid_y),
            Pos2::new(rect.right(), mid_y),
        ],
        Stroke::new(0.6_f32, Color32::from_rgb(32, 38, 48)),
    );

    let n = readout.points.len();
    if n < 2 {
        return;
    }

    let (lo, hi, color) = match readout.spec.kind {
        ProbeKind::Audio => {
            let scale = readout.disp_peak.clamp(0.25, 1.25);
            let col = if readout.clipped {
                Color32::from_rgb(250, 96, 102)
            } else {
                lerp_color(
                    Color32::from_rgb(56, 108, 98),
                    Color32::from_rgb(86, 236, 188),
                    readout.activity,
                )
            };
            (-scale, scale, col)
        }
        ProbeKind::Mod => {
            let span = (readout.disp_max - readout.disp_min).abs();
            let (lo, hi) = if span > 1e-4 {
                let pad = span * 0.12;
                (readout.disp_min - pad, readout.disp_max + pad)
            } else {
                let c = readout.last;
                (c - 1.0, c + 1.0)
            };
            (lo, hi, Color32::from_rgb(245, 200, 88))
        }
    };

    let inv_span = 1.0 / (hi - lo).max(1e-5);
    let mut pts = Vec::with_capacity(n);
    for (i, &val) in readout.points.iter().enumerate() {
        let t = i as f32 / (n - 1) as f32;
        let x = rect.left() + t * rect.width();
        let norm = ((val - lo) * inv_span).clamp(0.0, 1.0);
        let y = rect.bottom() - norm * rect.height();
        pts.push(Pos2::new(x, y));
    }
    let last_pt = *pts.last().unwrap();
    painter.add(egui::Shape::line(pts, Stroke::new(stroke_w, color)));
    if readout.spec.kind == ProbeKind::Mod && readout.has_data {
        painter.circle_filled(last_pt, 2.0, Color32::from_rgb(255, 232, 152));
    }
}

fn draw_probe_hover_popup(
    ctx: &egui::Context,
    id_salt: u64,
    anchor: Pos2,
    readout: &ProbeReadout,
    is_pinned: bool,
    playing: bool,
) {
    let screen = ctx.screen_rect();
    let popup_w = 236.0;
    let popup_h = 104.0;
    let x = if anchor.x + popup_w > screen.right() - 10.0 {
        (anchor.x - popup_w - 150.0).max(screen.left() + 8.0)
    } else {
        anchor.x
    };
    let y = anchor.y.clamp(
        screen.top() + 8.0,
        (screen.bottom() - popup_h - 8.0).max(8.0),
    );

    Area::new(Id::new(("live_probe_hover", id_salt)))
        .order(Order::Tooltip)
        .interactable(false)
        .fixed_pos(Pos2::new(x, y))
        .show(ctx, |ui| {
            Frame::new()
                .fill(Color32::from_rgb(18, 22, 29))
                .stroke(Stroke::new(1.1_f32, Color32::from_rgb(72, 154, 136)))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(popup_w - 16.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "{}  (g.{})",
                                readout.spec.label, readout.spec.prim
                            ))
                            .monospace()
                            .small()
                            .strong()
                            .color(Color32::from_rgb(154, 236, 208)),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("L{}", readout.spec.line))
                                    .monospace()
                                    .small()
                                    .weak(),
                            );
                        });
                    });
                    ui.add_space(4.0);
                    let (scope_rect, _) =
                        ui.allocate_exact_size(Vec2::new(popup_w - 16.0, 50.0), Sense::hover());
                    ui.painter()
                        .rect_filled(scope_rect, 4.0, Color32::from_rgb(12, 15, 20));
                    paint_probe_waveform(ui.painter(), scope_rect.shrink(3.0), readout, 1.5);
                    ui.add_space(3.0);
                    let stats = match readout.spec.kind {
                        ProbeKind::Audio => {
                            let rms_db = if readout.rms > 1e-5 {
                                20.0 * readout.rms.log10()
                            } else {
                                -96.0
                            };
                            let peak_db = if readout.peak > 1e-5 {
                                20.0 * readout.peak.log10()
                            } else {
                                -96.0
                            };
                            format!("RMS {rms_db:+.1} dB  ·  Peak {peak_db:+.1} dB")
                        }
                        ProbeKind::Mod => format!(
                            "Now {}  ·  Range {}..{}",
                            format_probe_scalar(readout.last),
                            format_probe_scalar(readout.min_val),
                            format_probe_scalar(readout.max_val),
                        ),
                    };
                    ui.label(RichText::new(stats).monospace().small());
                    let hint = if !playing {
                        "Press Space / Play to stream live signal"
                    } else if is_pinned {
                        "Click pill to unpin"
                    } else {
                        "Click pill to pin below editor"
                    };
                    ui.label(RichText::new(hint).small().weak().italics());
                });
        });
}

fn draw_pinned_probes_strip(
    ui: &mut Ui,
    live: &LiveEditorContext<'_>,
    pinned_lines: &mut Vec<usize>,
) {
    let mut unpin: Option<usize> = None;
    let active: Vec<&ProbeReadout> = pinned_lines
        .iter()
        .filter_map(|&ln| live.runtime.readout_for_line(ln))
        .collect();
    if active.is_empty() {
        return;
    }

    Frame::new()
        .fill(Color32::from_rgb(18, 22, 28))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(44, 66, 68)))
        .corner_radius(CornerRadius::same(5))
        .inner_margin(egui::Margin::symmetric(8, 5))
        .show(ui, |ui| {
            let count = active.len().max(1);
            let gap = 8.0;
            let avail_w = ui.available_width();
            let card_w =
                ((avail_w - (count.saturating_sub(1) as f32 * gap)) / count as f32).max(120.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for readout in active {
                    ui.allocate_ui_with_layout(
                        Vec2::new(card_w, 64.0),
                        egui::Layout::top_down(egui::Align::LEFT),
                        |ui| {
                            ui.set_max_width(card_w);
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "L{} {} (g.{})",
                                        readout.spec.line, readout.spec.label, readout.spec.prim
                                    ))
                                    .monospace()
                                    .small()
                                    .strong()
                                    .color(
                                        if readout.spec.kind == ProbeKind::Mod {
                                            Color32::from_rgb(245, 206, 108)
                                        } else {
                                            Color32::from_rgb(122, 232, 194)
                                        },
                                    ),
                                );
                                let val_text = match readout.spec.kind {
                                    ProbeKind::Audio => {
                                        let db = if readout.rms > 1e-5 {
                                            20.0 * readout.rms.log10()
                                        } else {
                                            -96.0
                                        };
                                        if readout.clipped {
                                            "CLIP".to_string()
                                        } else if db <= -60.0 {
                                            "idle".to_string()
                                        } else {
                                            format!("{db:+.1} dB")
                                        }
                                    }
                                    ProbeKind::Mod => format_probe_scalar(readout.last),
                                };
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .small_button("×")
                                            .on_hover_text("Unpin probe")
                                            .clicked()
                                        {
                                            unpin = Some(readout.spec.line);
                                        }
                                        ui.label(
                                            RichText::new(val_text).monospace().small().weak(),
                                        );
                                    },
                                );
                            });
                            let (scope_rect, _) =
                                ui.allocate_exact_size(Vec2::new(card_w, 42.0), Sense::hover());
                            ui.painter().rect_filled(
                                scope_rect,
                                3.0,
                                Color32::from_rgb(12, 15, 20),
                            );
                            ui.painter().rect_stroke(
                                scope_rect,
                                3.0,
                                Stroke::new(0.8_f32, Color32::from_rgb(36, 46, 54)),
                                egui::StrokeKind::Inside,
                            );
                            paint_probe_waveform(
                                ui.painter(),
                                scope_rect.shrink(3.0),
                                readout,
                                1.5,
                            );
                        },
                    );
                }
            });
        });

    if let Some(ln) = unpin {
        pinned_lines.retain(|&x| x != ln);
    }
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix =
        |c0: u8, c1: u8| -> u8 { (f32::from(c0) + (f32::from(c1) - f32::from(c0)) * t) as u8 };
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

fn draw_autocomplete_popup(
    ctx: &egui::Context,
    id_salt: u64,
    anchor: Pos2,
    comp: &CompletionResult,
    selected_idx: usize,
) -> Option<usize> {
    let mut clicked = None;
    let screen = ctx.screen_rect();
    let popup_w = 370.0_f32.min(screen.width() - 24.0);
    let est_h = (comp.items.len().min(8) as f32 * 22.0 + 54.0).min(240.0);
    let x = anchor.x.clamp(
        screen.left() + 8.0,
        (screen.right() - popup_w - 8.0).max(8.0),
    );
    let y = if anchor.y + est_h > screen.bottom() - 8.0 {
        (anchor.y - est_h - 22.0).max(screen.top() + 8.0)
    } else {
        anchor.y
    };

    Area::new(Id::new(("lua_autocomplete_popup", id_salt)))
        .order(Order::Foreground)
        .fixed_pos(Pos2::new(x, y))
        .show(ctx, |ui| {
            Frame::new()
                .fill(Color32::from_rgb(24, 28, 36))
                .stroke(Stroke::new(1.2_f32, Color32::from_rgb(70, 128, 138)))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(egui::Margin::same(6))
                .show(ui, |ui| {
                    ui.set_width(popup_w);
                    if let Some(sig) = &comp.signature_hint {
                        Frame::new()
                            .fill(Color32::from_rgb(20, 36, 44))
                            .stroke(Stroke::new(0.8_f32, Color32::from_rgb(56, 122, 132)))
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(egui::Margin::symmetric(6, 3))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(sig)
                                            .monospace()
                                            .small()
                                            .strong()
                                            .color(Color32::from_rgb(116, 232, 194)),
                                    )
                                    .truncate(),
                                );
                            });
                        ui.add_space(3.0);
                    }
                    ScrollArea::vertical()
                        .id_salt(("ac_scroll", id_salt))
                        .max_height(175.0)
                        .show(ui, |ui| {
                            for (idx, item) in comp.items.iter().enumerate() {
                                let selected = idx == selected_idx;
                                let row_bg = if selected {
                                    Color32::from_rgb(38, 72, 86)
                                } else {
                                    Color32::TRANSPARENT
                                };
                                let resp = Frame::new()
                                    .fill(row_bg)
                                    .corner_radius(CornerRadius::same(3))
                                    .inner_margin(egui::Margin::symmetric(5, 2))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(item.kind.badge())
                                                    .monospace()
                                                    .small()
                                                    .strong()
                                                    .color(badge_color(item.kind)),
                                            );
                                            ui.label(
                                                RichText::new(&item.label)
                                                    .monospace()
                                                    .strong()
                                                    .color(Color32::from_rgb(232, 238, 246)),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(&item.detail)
                                                                .monospace()
                                                                .small()
                                                                .weak(),
                                                        )
                                                        .truncate(),
                                                    );
                                                },
                                            );
                                        });
                                    })
                                    .response;
                                if resp.interact(egui::Sense::click()).clicked() {
                                    clicked = Some(idx);
                                }
                            }
                        });

                    if let Some(active) = comp.items.get(selected_idx) {
                        ui.separator();
                        ui.label(
                            RichText::new(&active.docs)
                                .small()
                                .color(Color32::from_rgb(184, 206, 224)),
                        );
                        ui.label(
                            RichText::new("Tab / Enter insert · Up/Down navigate · Esc close")
                                .small()
                                .weak(),
                        );
                    }
                });
        });

    clicked
}

fn draw_api_arg_tweaker_bar(
    ui: &mut Ui,
    source: &mut String,
    id_salt: u64,
    text_id: Id,
    fixed_height: f32,
    state: &mut EditorState,
) -> bool {
    let inspection = inspect_call_at_cursor(source, state.cursor_char);
    let mut edited = false;
    let inner_h = (fixed_height - 8.0).max(20.0);

    let (fill, stroke) = if inspection.is_some() {
        (Color32::from_rgb(18, 24, 31), Color32::from_rgb(48, 92, 98))
    } else {
        (Color32::from_rgb(17, 20, 26), Color32::from_rgb(34, 40, 50))
    };

    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), fixed_height),
        egui::Layout::top_down(egui::Align::LEFT),
        |ui| {
            Frame::new()
                .fill(fill)
                .stroke(Stroke::new(1.0_f32, stroke))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(egui::Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.set_min_size(Vec2::new(ui.available_width().max(100.0), inner_h));
                    ui.set_max_height(inner_h);
                    if let Some(insp) = inspection {
                        if draw_inspected_call_controls(ui, source, id_salt, text_id, &insp, state)
                        {
                            edited = true;
                        }
                    } else {
                        state.arg_edit_target = None;
                        state.arg_drag = None;
                        ui.horizontal_centered(|ui| {
                            ui.label(
                                RichText::new("Inspector")
                                    .monospace()
                                    .small()
                                    .strong()
                                    .color(Color32::from_rgb(98, 128, 138)),
                            );
                            ui.separator();
                            ui.add(
                                egui::Label::new(
                                    RichText::new(
                                        "Place cursor on any g.*, param.*, ui widget, plugin, or numeric local to edit live",
                                    )
                                    .small()
                                    .weak(),
                                )
                                .truncate(),
                            );
                        });
                    }
                });
        },
    );
    edited
}

fn draw_inspected_call_controls(
    ui: &mut Ui,
    source: &mut String,
    id_salt: u64,
    text_id: Id,
    insp: &CallInspection,
    state: &mut EditorState,
) -> bool {
    let mut pending_replace: Option<(usize, usize, String)> = None;
    let mut pending_insert_opt: Option<(bool, usize, &'static str, &'static str)> = None;

    ScrollArea::horizontal()
        .id_salt(("api_arg_tweaker_scroll", id_salt))
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                // Call badge
                Frame::new()
                    .fill(Color32::from_rgb(26, 46, 54))
                    .stroke(Stroke::new(0.8_f32, Color32::from_rgb(66, 142, 136)))
                    .corner_radius(CornerRadius::same(3))
                    .inner_margin(egui::Margin::symmetric(5, 1))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(&insp.call_name)
                                .monospace()
                                .small()
                                .strong()
                                .color(Color32::from_rgb(122, 236, 198)),
                        );
                    });

                for arg in &insp.args {
                    if let Some(new_text) =
                        draw_single_call_arg(ui, id_salt, &insp.call_name, arg, state)
                    {
                        pending_replace = Some((arg.val_start, arg.val_end, new_text));
                    }
                }

                let insert_target = insp
                    .close_brace_byte
                    .map(|b| (false, b))
                    .or_else(|| insp.close_paren_byte.map(|b| (true, b)));
                if let Some((wrap_in_table, close_byte)) = insert_target {
                    for &(opt_key, opt_default) in &insp.missing_options {
                        let btn = egui::Button::new(
                            RichText::new(format!("+ {opt_key}"))
                                .monospace()
                                .small()
                                .color(Color32::from_rgb(138, 178, 194)),
                        )
                        .fill(Color32::from_rgb(22, 29, 38))
                        .stroke(Stroke::new(0.8_f32, Color32::from_rgb(46, 62, 76)));
                        let tip = if wrap_in_table {
                            format!("Insert `, {{ {opt_key} = {opt_default} }}`")
                        } else {
                            format!("Insert `{opt_key} = {opt_default}`")
                        };
                        if ui.add(btn).on_hover_text(tip).clicked() {
                            pending_insert_opt =
                                Some((wrap_in_table, close_byte, opt_key, opt_default));
                        }
                    }
                }
            });
        });

    if let Some((start, end, replacement)) = pending_replace {
        apply_source_byte_edit(ui.ctx(), source, text_id, start, end, &replacement, state);
        return true;
    }

    if let Some((wrap_in_table, close_byte, key, default_expr)) = pending_insert_opt {
        let cursor_byte = char_to_byte_idx(source, state.cursor_char);
        let inserted = if wrap_in_table {
            insert_missing_paren_option(source, close_byte, key, default_expr)
        } else {
            insert_missing_table_option(source, close_byte, key, default_expr)
        };
        if let Some((inserted_at, inserted_len)) = inserted {
            if cursor_byte > inserted_at {
                let added_chars = source[inserted_at..inserted_at + inserted_len]
                    .chars()
                    .count();
                state.cursor_char += added_chars;
                sync_textedit_cursor(ui.ctx(), text_id, state.cursor_char);
            }
            return true;
        }
    }

    false
}

fn draw_single_call_arg(
    ui: &mut Ui,
    id_salt: u64,
    call_name: &str,
    arg: &CallArg,
    state: &mut EditorState,
) -> Option<String> {
    let target = (call_name.to_string(), arg.key.clone());
    if state.arg_edit_target.as_ref() == Some(&target) {
        return draw_inline_arg_text_edit(ui, id_salt, &arg.key, state);
    }

    match &arg.value {
        CallArgValue::Number {
            value,
            min,
            max,
            step,
            integer,
        } => draw_arg_number_pill(
            ui, id_salt, call_name, &arg.key, *value, *min, *max, *step, *integer, state,
        ),
        CallArgValue::Enum {
            current,
            options,
            quote,
        } => draw_arg_enum_pill(ui, &arg.key, current, options, *quote),
        CallArgValue::Bool(val) => draw_arg_bool_pill(ui, &arg.key, *val),
        CallArgValue::Expr(expr) => draw_arg_expr_pill(ui, call_name, &arg.key, expr, state),
    }
}

fn draw_inline_arg_text_edit(
    ui: &mut Ui,
    id_salt: u64,
    key: &str,
    state: &mut EditorState,
) -> Option<String> {
    let mut committed = None;
    ui.label(
        RichText::new(format!("{key}:"))
            .monospace()
            .small()
            .color(Color32::from_rgb(154, 174, 194)),
    );
    let edit_id = Id::new(("repl_arg_edit", id_salt, key));
    let resp = ui.add(
        TextEdit::singleline(&mut state.arg_edit_buf)
            .id(edit_id)
            .font(FontId::monospace(11.0))
            .desired_width(82.0)
            .margin(egui::Margin::symmetric(4, 1)),
    );
    if state.arg_edit_needs_focus {
        resp.request_focus();
        state.arg_edit_needs_focus = false;
    }
    let enter = ui.input(|i| i.key_pressed(Key::Enter));
    let esc = ui.input(|i| i.key_pressed(Key::Escape));
    if esc {
        state.arg_edit_target = None;
    } else if (enter && resp.has_focus()) || resp.lost_focus() {
        let trimmed = state.arg_edit_buf.trim().to_string();
        state.arg_edit_target = None;
        if !trimmed.is_empty() {
            committed = Some(trimmed);
        }
    }
    committed
}

#[expect(clippy::too_many_arguments, reason = "REPL numeric scrubber pill")]
fn draw_arg_number_pill(
    ui: &mut Ui,
    id_salt: u64,
    call_name: &str,
    key: &str,
    value: f64,
    min: f64,
    max: f64,
    step: f64,
    integer: bool,
    state: &mut EditorState,
) -> Option<String> {
    let accum_key = format!("{id_salt}:{call_name}:{key}");
    let display = if let Some(d) = state.arg_drag.as_ref().filter(|d| d.key == accum_key) {
        format_lua_number_fixed(value, d.decimals)
    } else {
        format_lua_number(value, integer)
    };
    let text = format!("{key}: {display}");
    let width = (text.chars().count() as f32 * 6.8 + 16.0).clamp(62.0, 150.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 20.0), Sense::click_and_drag());
    let active = resp.hovered() || resp.dragged();

    let bg = if resp.dragged() {
        Color32::from_rgb(28, 56, 62)
    } else if resp.hovered() {
        Color32::from_rgb(24, 38, 48)
    } else {
        Color32::from_rgb(20, 28, 36)
    };
    let border = if active {
        Color32::from_rgb(96, 232, 190)
    } else {
        Color32::from_rgb(50, 84, 96)
    };

    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, bg);
    painter.rect_stroke(
        rect,
        3.0,
        Stroke::new(if active { 1.1_f32 } else { 0.8_f32 }, border),
        egui::StrokeKind::Inside,
    );

    // Subtle normalized progress bar along the bottom edge of the pill.
    let norm = if max > min {
        ((value - min) / (max - min)).clamp(0.0, 1.0) as f32
    } else {
        0.5
    };
    let bar = Rect::from_min_max(
        Pos2::new(rect.left() + 2.0, rect.bottom() - 2.5),
        Pos2::new(
            rect.left() + 2.0 + (rect.width() - 4.0) * norm,
            rect.bottom() - 1.0,
        ),
    );
    painter.rect_filled(bar, 1.0, Color32::from_rgb(76, 206, 172));

    painter.text(
        rect.center() - Vec2::new(0.0, 0.5),
        Align2::CENTER_CENTER,
        &text,
        FontId::monospace(10.5),
        if active {
            Color32::from_rgb(230, 248, 242)
        } else {
            Color32::from_rgb(192, 224, 218)
        },
    );

    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }

    let accum_key = format!("{id_salt}:{call_name}:{key}");
    let updated = step_number_drag(
        ui, &resp, accum_key, value, min, max, step, integer, None, state,
    );
    if updated.is_none() && !resp.dragged() && !resp.drag_stopped() && resp.clicked() {
        state.arg_edit_target = Some((call_name.to_string(), key.to_string()));
        state.arg_edit_buf = display;
        state.arg_edit_needs_focus = true;
    }

    resp.on_hover_text(format!(
        "{key} = {value} (range {min}..{max})\nDrag horizontally to scrub · Shift = fine · Click to type exact value"
    ));
    updated
}

fn draw_arg_enum_pill(
    ui: &mut Ui,
    key: &str,
    current: &str,
    options: &[(&'static str, &'static str)],
    quote: char,
) -> Option<String> {
    let mut picked = None;
    let label = RichText::new(format!("{key}: {current}"))
        .monospace()
        .small()
        .color(Color32::from_rgb(245, 206, 118));
    ui.menu_button(label, |ui| {
        ui.set_min_width(180.0);
        for &(opt, doc) in options {
            let selected = opt == current;
            let text = RichText::new(opt).monospace().small().color(if selected {
                Color32::from_rgb(112, 236, 192)
            } else {
                Color32::from_rgb(220, 228, 238)
            });
            if ui
                .selectable_label(selected, text)
                .on_hover_text(doc)
                .clicked()
            {
                if opt != current {
                    picked = Some(format!("{quote}{opt}{quote}"));
                }
                ui.close_menu();
            }
        }
    })
    .response
    .on_hover_text(format!("Click to switch `{key}` option live"));
    picked
}

fn draw_arg_bool_pill(ui: &mut Ui, key: &str, current: bool) -> Option<String> {
    let (fill, border, text_col) = if current {
        (
            Color32::from_rgb(28, 66, 56),
            Color32::from_rgb(84, 212, 168),
            Color32::from_rgb(186, 246, 224),
        )
    } else {
        (
            Color32::from_rgb(24, 28, 36),
            Color32::from_rgb(64, 72, 86),
            Color32::from_rgb(164, 174, 188),
        )
    };
    let btn = egui::Button::new(
        RichText::new(format!("{key}: {current}"))
            .monospace()
            .small()
            .color(text_col),
    )
    .fill(fill)
    .stroke(Stroke::new(0.9_f32, border));
    if ui
        .add(btn)
        .on_hover_text(format!("Click to toggle `{key}` live"))
        .clicked()
    {
        return Some(if current { "false" } else { "true" }.to_string());
    }
    None
}

fn draw_arg_expr_pill(
    ui: &mut Ui,
    call_name: &str,
    key: &str,
    expr: &str,
    state: &mut EditorState,
) -> Option<String> {
    let short = if expr.chars().count() > 16 {
        let cut: String = expr.chars().take(15).collect();
        format!("{cut}…")
    } else {
        expr.to_string()
    };
    let btn = egui::Button::new(
        RichText::new(format!("{key}: {short}"))
            .monospace()
            .small()
            .color(Color32::from_rgb(154, 168, 186)),
    )
    .fill(Color32::from_rgb(20, 24, 31))
    .stroke(Stroke::new(0.7_f32, Color32::from_rgb(44, 52, 64)));
    if ui
        .add(btn)
        .on_hover_text(format!("{key} = {expr}\nClick to edit expression inline"))
        .clicked()
    {
        state.arg_edit_target = Some((call_name.to_string(), key.to_string()));
        state.arg_edit_buf = expr.to_string();
        state.arg_edit_needs_focus = true;
    }
    None
}

fn apply_source_byte_edit(
    ctx: &egui::Context,
    source: &mut String,
    text_id: Id,
    start: usize,
    end: usize,
    replacement: &str,
    state: &mut EditorState,
) {
    let cursor_byte = char_to_byte_idx(source, state.cursor_char);
    let delta = replace_byte_range(source, start, end, replacement);
    if cursor_byte >= end {
        state.cursor_char = (state.cursor_char as isize + delta).max(0) as usize;
    } else if cursor_byte > start {
        state.cursor_char = source[..start].chars().count() + replacement.chars().count();
    }
    sync_textedit_cursor(ctx, text_id, state.cursor_char);
}

fn draw_delayed_hover_popups(
    ui: &Ui,
    source: &str,
    refusal: Option<&RefusalError>,
    id_salt: u64,
    active_live: Option<&LiveEditorContext<'_>>,
    scroll_out: &EditorScrollOutput,
    state: &mut EditorState,
) {
    let now = Instant::now();
    let user_active = scroll_out.edited_this_frame
        || scroll_out.inline_source_edit.is_some()
        || ui.input(|i| {
            !i.keys_down.is_empty()
                || i.pointer.any_down()
                || i.raw_scroll_delta != Vec2::ZERO
                || i.smooth_scroll_delta != Vec2::ZERO
        });
    if user_active {
        state.hover_dwell = None;
        state.suppress_hover_until = Some(now + Duration::from_millis(650));
        return;
    }
    if state.suppress_hover_until.is_some_and(|until| now < until) {
        state.hover_dwell = None;
        return;
    }

    let Some(ptr) = ui.ctx().pointer_hover_pos() else {
        state.hover_dwell = None;
        return;
    };

    if let (Some((anchor, line)), Some(lv)) = (scroll_out.hovered_probe, active_live) {
        if let Some(readout) = lv.runtime.readout_for_line(line) {
            if check_hover_dwell(
                &mut state.hover_dwell,
                HoverDwellKey::Probe(line),
                ptr,
                now,
                Duration::from_millis(160),
            ) {
                let is_pinned = state.pinned_probe_lines.contains(&line);
                draw_probe_hover_popup(ui.ctx(), id_salt, anchor, readout, is_pinned, lv.playing);
            }
            return;
        }
    }

    if let (Some(anchor), Some(err)) = (scroll_out.hovered_error, refusal) {
        let err_line = err.line.unwrap_or(0);
        if check_hover_dwell(
            &mut state.hover_dwell,
            HoverDwellKey::Error(err_line),
            ptr,
            now,
            Duration::from_millis(260),
        ) {
            draw_error_hover_tooltip(ui.ctx(), id_salt, anchor, err);
        }
        return;
    }

    if state.last_completions.is_none() {
        if let Some((anchor, hover_char)) = scroll_out.hovered_code_char {
            if let Some(info) = hover_help_at_char(source, hover_char) {
                if check_hover_dwell(
                    &mut state.hover_dwell,
                    HoverDwellKey::Api(info.title.clone()),
                    ptr,
                    now,
                    Duration::from_millis(480),
                ) {
                    draw_api_hover_card(ui.ctx(), id_salt, anchor, &info);
                }
                return;
            }
        }
    }

    state.hover_dwell = None;
}

fn check_hover_dwell(
    slot: &mut Option<HoverDwell>,
    key: HoverDwellKey,
    ptr: Pos2,
    now: Instant,
    delay: Duration,
) -> bool {
    if let Some(dwell) = slot.as_mut() {
        if dwell.key == key {
            let elapsed = now.saturating_duration_since(dwell.since);
            if elapsed >= delay {
                return true;
            }
            if ptr.distance(dwell.pos) > 5.0 {
                dwell.pos = ptr;
                dwell.since = now;
            }
            return false;
        }
    }
    *slot = Some(HoverDwell {
        key,
        pos: ptr,
        since: now,
    });
    false
}

fn draw_error_hover_tooltip(ctx: &egui::Context, id_salt: u64, anchor: Pos2, err: &RefusalError) {
    let screen = ctx.screen_rect();
    let popup_w = 380.0_f32.min(screen.width() - 24.0);
    let x = anchor.x.clamp(
        screen.left() + 8.0,
        (screen.right() - popup_w - 8.0).max(8.0),
    );
    let y = if anchor.y + 92.0 > screen.bottom() - 8.0 {
        (anchor.y - 108.0).max(screen.top() + 8.0)
    } else {
        anchor.y
    };

    Area::new(Id::new(("lua_error_hover", id_salt)))
        .order(Order::Tooltip)
        .interactable(false)
        .fixed_pos(Pos2::new(x, y))
        .show(ctx, |ui| {
            Frame::new()
                .fill(Color32::from_rgb(44, 18, 22))
                .stroke(Stroke::new(1.2_f32, Color32::from_rgb(228, 86, 94)))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(popup_w - 16.0);
                    let title = match err.line {
                        Some(l) => format!("Script Refused · {} · Line {l}", err.stage),
                        None => format!("Script Refused · {}", err.stage),
                    };
                    ui.label(
                        RichText::new(title)
                            .small()
                            .strong()
                            .color(Color32::from_rgb(255, 146, 152)),
                    );
                    ui.add_space(3.0);
                    ui.label(
                        RichText::new(&err.message)
                            .monospace()
                            .small()
                            .color(Color32::from_rgb(252, 224, 226)),
                    );
                    ui.add_space(3.0);
                    ui.label(
                        RichText::new(
                            "Audio continues running with the last valid compiled graph.",
                        )
                        .small()
                        .weak()
                        .italics(),
                    );
                });
        });
}

fn draw_api_hover_card(ctx: &egui::Context, id_salt: u64, anchor: Pos2, info: &HoverInfo) {
    let screen = ctx.screen_rect();
    let popup_w = 360.0_f32.min(screen.width() - 24.0);
    let est_h = (84.0 + info.fields.len().min(8) as f32 * 18.0).min(240.0);
    let x = anchor.x.clamp(
        screen.left() + 8.0,
        (screen.right() - popup_w - 8.0).max(8.0),
    );
    let y = if anchor.y + est_h > screen.bottom() - 8.0 {
        (anchor.y - est_h - 22.0).max(screen.top() + 8.0)
    } else {
        anchor.y
    };

    Area::new(Id::new(("lua_api_hover_card", id_salt)))
        .order(Order::Tooltip)
        .interactable(false)
        .fixed_pos(Pos2::new(x, y))
        .show(ctx, |ui| {
            Frame::new()
                .fill(Color32::from_rgb(20, 24, 32))
                .stroke(Stroke::new(1.1_f32, Color32::from_rgb(68, 134, 142)))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(popup_w - 16.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(&info.title)
                                .monospace()
                                .strong()
                                .color(Color32::from_rgb(116, 232, 194)),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(&info.category)
                                    .small()
                                    .color(Color32::from_rgb(138, 162, 184)),
                            );
                        });
                    });
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(&info.signature)
                            .monospace()
                            .small()
                            .color(Color32::from_rgb(218, 230, 242)),
                    );
                    ui.add_space(3.0);
                    ui.label(
                        RichText::new(&info.docs)
                            .small()
                            .color(Color32::from_rgb(184, 196, 212)),
                    );
                    if !info.fields.is_empty() {
                        ui.add_space(4.0);
                        ui.separator();
                        ui.add_space(2.0);
                        for &(opt, ty, doc) in info.fields.iter().take(8) {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(opt)
                                        .monospace()
                                        .small()
                                        .strong()
                                        .color(Color32::from_rgb(142, 224, 212)),
                                );
                                ui.label(
                                    RichText::new(ty)
                                        .monospace()
                                        .small()
                                        .color(Color32::from_rgb(240, 198, 114)),
                                );
                                ui.add(
                                    egui::Label::new(RichText::new(doc).small().weak()).truncate(),
                                );
                            });
                        }
                    }
                });
        });
}

fn sync_textedit_cursor(ctx: &egui::Context, text_id: Id, cursor_char: usize) {
    if let Some(mut te_state) = TextEdit::load_state(ctx, text_id) {
        te_state
            .cursor
            .set_char_range(Some(CCursorRange::one(CCursor::new(cursor_char))));
        te_state.store(ctx, text_id);
    }
}

#[expect(clippy::too_many_arguments, reason = "fixed-height status footer")]
fn draw_editor_footer(
    ui: &mut Ui,
    source: &str,
    refusal: Option<&RefusalError>,
    line: usize,
    col: usize,
    fixed_height: f32,
    probe_count: usize,
    state: &mut EditorState,
) {
    let (fill, stroke) = if refusal.is_some() {
        (
            Color32::from_rgb(44, 20, 24),
            Color32::from_rgb(208, 76, 84),
        )
    } else {
        (Color32::from_rgb(19, 22, 28), Color32::from_rgb(42, 48, 58))
    };

    let inner_h = (fixed_height - 12.0).max(28.0);
    ui.allocate_ui_with_layout(
        egui::Vec2::new(ui.available_width(), fixed_height),
        egui::Layout::top_down(egui::Align::LEFT),
        |ui| {
            Frame::new()
                .fill(fill)
                .stroke(Stroke::new(1.0_f32, stroke))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.set_min_size(egui::Vec2::new(
                        ui.available_width().max(100.0),
                        inner_h,
                    ));
                    ui.set_max_height(inner_h);
                    if let Some(err) = refusal {
                        draw_footer_error(ui, err, line, col, state);
                    } else if let Some(help) = context_help_at_cursor(source, state.cursor_char) {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("Ln {line}, Col {col}"))
                                    .monospace()
                                    .small()
                                    .color(Color32::from_rgb(142, 158, 178)),
                            );
                            ui.separator();
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&help.signature)
                                        .monospace()
                                        .small()
                                        .color(Color32::from_rgb(104, 224, 188)),
                                )
                                .truncate(),
                            );
                        });
                        ui.add(
                            egui::Label::new(
                                RichText::new(&help.docs)
                                    .small()
                                    .color(Color32::from_rgb(182, 194, 210)),
                            )
                            .truncate(),
                        )
                        .on_hover_text(&help.docs);
                    } else {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("Ln {line}, Col {col}"))
                                    .monospace()
                                    .small()
                                    .color(Color32::from_rgb(142, 158, 178)),
                            );
                            ui.separator();
                            ui.label(
                                RichText::new("Ready")
                                    .small()
                                    .color(Color32::from_rgb(112, 212, 166)),
                            );
                            if ui.available_width() >= 280.0 {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new(
                                                "Ctrl/Opt+Space complete · Alt+drag numbers · Cmd/Ctrl+Enter apply",
                                            )
                                            .small()
                                            .weak(),
                                        );
                                    },
                                );
                            }
                        });
                        let detail = if probe_count > 0 {
                            format!(
                                "Live View: {probe_count} inline probes · hover any waveform for stats, click to pin"
                            )
                        } else {
                            "Place cursor inside any g.* or param.* call for live parameter hints"
                                .to_string()
                        };
                        ui.add(
                            egui::Label::new(RichText::new(detail).small().weak()).truncate(),
                        );
                    }
                });
        },
    );
}

fn draw_footer_error(
    ui: &mut Ui,
    err: &RefusalError,
    line: usize,
    col: usize,
    state: &mut EditorState,
) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("Ln {line}, Col {col}"))
                .monospace()
                .small()
                .color(Color32::from_rgb(176, 152, 158)),
        );
        ui.separator();
        if let Some(err_line) = err.line {
            if ui
                .small_button(
                    RichText::new(format!("⚠ Line {err_line}"))
                        .color(Color32::from_rgb(255, 146, 150)),
                )
                .on_hover_text("Jump cursor to error line")
                .clicked()
            {
                state.pending_jump_line = Some(err_line);
            }
        }
        ui.label(
            RichText::new(format!("Refused · {}", err.stage))
                .small()
                .strong()
                .color(Color32::from_rgb(255, 138, 144)),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new("Audio keeps last valid graph").small().weak());
        });
    });
    ui.add(
        egui::Label::new(
            RichText::new(&err.message)
                .monospace()
                .small()
                .color(Color32::from_rgb(252, 214, 218)),
        )
        .truncate(),
    )
    .on_hover_text(&err.message);
}

fn draw_api_reference_drawer(ui: &mut Ui, state: &mut EditorState, height: f32) {
    Frame::new()
        .fill(Color32::from_rgb(18, 21, 27))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(54, 72, 86)))
        .corner_radius(CornerRadius::same(5))
        .inner_margin(egui::Margin::same(6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.set_min_height(height - 14.0);
            ui.horizontal(|ui| {
                let heading = if ui.available_width() < 460.0 {
                    "LUA API (tap to insert)"
                } else {
                    "RACKKIT LUA API (click to insert at cursor)"
                };
                let filter_w = (ui.available_width() * 0.38).clamp(86.0, 140.0);
                ui.label(
                    RichText::new(heading)
                        .small()
                        .strong()
                        .color(Color32::from_rgb(112, 214, 228)),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("×").clicked() {
                        state.show_api_ref = false;
                    }
                    ui.add(
                        TextEdit::singleline(&mut state.api_filter)
                            .desired_width(filter_w)
                            .hint_text("Filter API…"),
                    );
                });
            });
            ui.add_space(3.0);

            let needle = state.api_filter.trim().to_ascii_lowercase();
            let all_groups: [(&str, &[crate::lua_api::ApiEntry], &str); 4] = [
                ("Graph Primitives (g.*)", GRAPH_PRIMITIVES, "g."),
                ("Parameters (param.*)", PARAM_METHODS, "param."),
                ("Context (ctx.*)", CTX_FIELDS, "ctx."),
                ("Structure & UI", TOP_LEVEL_API, ""),
            ];

            ScrollArea::vertical()
                .id_salt("api_ref_drawer_scroll")
                .max_height((height - 46.0).max(80.0))
                .show(ui, |ui| {
                    for (heading, entries, prefix) in all_groups {
                        let matching: Vec<_> = entries
                            .iter()
                            .filter(|e| {
                                needle.is_empty()
                                    || e.category.to_ascii_lowercase().contains(&needle)
                                    || e.name.to_ascii_lowercase().contains(&needle)
                                    || e.signature.to_ascii_lowercase().contains(&needle)
                                    || e.docs.to_ascii_lowercase().contains(&needle)
                            })
                            .collect();
                        if matching.is_empty() {
                            continue;
                        }
                        ui.label(RichText::new(heading).small().strong().weak());
                        for e in matching {
                            ui.horizontal(|ui| {
                                let insert = format!("{prefix}{}", e.snippet);
                                let offset = insert
                                    .find("= ,")
                                    .map(|i| i + 2)
                                    .or_else(|| insert.find("()").map(|i| i + 1));
                                if ui
                                    .small_button(
                                        RichText::new(e.signature)
                                            .monospace()
                                            .color(Color32::from_rgb(104, 224, 188)),
                                    )
                                    .on_hover_text(format!("{}\n\nClick to insert snippet", e.docs))
                                    .clicked()
                                {
                                    state.pending_insert = Some((insert, offset));
                                }
                                ui.add(
                                    egui::Label::new(RichText::new(e.docs).small().weak())
                                        .truncate(),
                                );
                            });
                        }
                        ui.add_space(3.0);
                    }
                });
        });
}

fn badge_color(kind: CompletionKind) -> Color32 {
    match kind {
        CompletionKind::Primitive => Color32::from_rgb(86, 224, 182),
        CompletionKind::Api => Color32::from_rgb(108, 198, 246),
        CompletionKind::Option => Color32::from_rgb(245, 186, 118),
        CompletionKind::EnumValue => Color32::from_rgb(163, 217, 140),
        CompletionKind::ParamVar => Color32::from_rgb(246, 212, 108),
        CompletionKind::LocalVar => Color32::from_rgb(186, 206, 232),
        CompletionKind::Function => Color32::from_rgb(242, 214, 132),
        CompletionKind::Math => Color32::from_rgb(142, 212, 238),
        CompletionKind::Keyword => Color32::from_rgb(198, 146, 240),
    }
}

fn apply_completion(source: &mut String, comp: &CompletionResult, item: &CompletionItem) -> usize {
    splice_text(
        source,
        comp.replace_start,
        comp.replace_end,
        &item.insert_text,
        item.cursor_offset,
    )
}

fn splice_text(
    source: &mut String,
    start_char: usize,
    end_char: usize,
    replacement: &str,
    cursor_offset: Option<usize>,
) -> usize {
    let start_b = char_to_byte_idx(source, start_char);
    let end_b = char_to_byte_idx(source, end_char.max(start_char));
    source.replace_range(start_b..end_b, replacement);
    start_char + cursor_offset.unwrap_or_else(|| replacement.chars().count())
}

fn compute_auto_indent(source: &str, caret_char: usize) -> String {
    let byte_idx = char_to_byte_idx(source, caret_char);
    let prefix = &source[..byte_idx];
    let line = prefix.rsplit('\n').next().unwrap_or("");
    let base: String = line
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();
    let trimmed = line.trim_end();
    let open_block = trimmed.ends_with("then")
        || trimmed.ends_with("do")
        || trimmed.ends_with('{')
        || trimmed.ends_with("else")
        || (trimmed.starts_with("function ") || trimmed.starts_with("local function "))
            && trimmed.ends_with(')');
    if open_block {
        format!("{base}  ")
    } else {
        base
    }
}

fn cursor_line_col(source: &str, caret_char: usize) -> (usize, usize) {
    let byte_idx = char_to_byte_idx(source, caret_char);
    let prefix = &source[..byte_idx];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let col = prefix.rsplit('\n').next().map_or(0, |s| s.chars().count()) + 1;
    (line, col)
}

fn line_start_char_idx(source: &str, target_line: usize) -> usize {
    if target_line <= 1 {
        return 0;
    }
    let mut line = 1usize;
    for (ci, ch) in source.chars().enumerate() {
        if ch == '\n' {
            line += 1;
            if line == target_line {
                return ci + 1;
            }
        }
    }
    source.chars().count()
}

/// Builds a syntax-highlighted `LayoutJob` for Lua + rackkit DSL with error & active-line tint.
fn highlight_lua(
    text: &str,
    font_id: &FontId,
    error_line: Option<usize>,
    active_line: Option<usize>,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    let total_lines = text.split('\n').count();
    for (idx, line) in text.split('\n').enumerate() {
        let line_no = idx + 1;
        let is_err = error_line == Some(line_no);
        let bg = if is_err {
            Color32::from_rgb(76, 26, 30)
        } else if active_line == Some(line_no) {
            Color32::from_rgb(26, 31, 40)
        } else {
            Color32::TRANSPARENT
        };
        highlight_lua_line(&mut job, line, font_id, bg, is_err);
        if line_no < total_lines {
            job.append(
                "\n",
                0.0,
                TextFormat {
                    font_id: font_id.clone(),
                    color: Color32::WHITE,
                    background: bg,
                    ..Default::default()
                },
            );
        }
    }
    job
}

fn highlight_lua_line(
    job: &mut LayoutJob,
    line: &str,
    font_id: &FontId,
    bg: Color32,
    is_error_line: bool,
) {
    let bytes = line.as_bytes();
    let mut i = 0;
    let underline = if is_error_line {
        Stroke::new(1.4_f32, Color32::from_rgb(245, 92, 98))
    } else {
        Stroke::NONE
    };

    let push = |job: &mut LayoutJob, slice: &str, color: Color32, with_err: bool| {
        if !slice.is_empty() {
            job.append(
                slice,
                0.0,
                TextFormat {
                    font_id: font_id.clone(),
                    color,
                    background: bg,
                    underline: if with_err { underline } else { Stroke::NONE },
                    ..Default::default()
                },
            );
        }
    };

    let mut after_dot = false;
    while i < bytes.len() {
        let b = bytes[i];
        // Line comment `--`
        if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            push(job, &line[i..], Color32::from_rgb(112, 128, 144), false);
            return;
        }
        // Quoted string
        if b == b'"' || b == b'\'' {
            after_dot = false;
            let quote = b;
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            push(job, &line[start..i], Color32::from_rgb(163, 217, 140), true);
            continue;
        }
        // Numbers
        if b.is_ascii_digit() {
            after_dot = false;
            let start = i;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.' || bytes[i] == b'_')
            {
                i += 1;
            }
            push(job, &line[start..i], Color32::from_rgb(235, 186, 118), true);
            continue;
        }
        // Identifiers / keywords / table keys / member primitives / function calls
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &line[start..i];
            let next_non_ws = line[i..].bytes().find(|c| !c.is_ascii_whitespace());
            let is_table_key =
                next_non_ws == Some(b'=') && !line[i..].trim_start().starts_with("==");
            let is_call = matches!(next_non_ws, Some(b'(' | b'{'));

            let color = if LUA_KEYWORDS.contains(&ident) {
                Color32::from_rgb(198, 146, 240)
            } else if after_dot {
                Color32::from_rgb(86, 224, 182)
            } else if RACKKIT_DSL.contains(&ident) {
                Color32::from_rgb(108, 198, 246)
            } else if is_table_key {
                Color32::from_rgb(242, 174, 128)
            } else if is_call {
                Color32::from_rgb(246, 216, 130)
            } else {
                Color32::from_rgb(220, 226, 236)
            };
            after_dot = false;
            push(job, ident, color, true);
            continue;
        }
        // Punctuation / whitespace
        let ch = line[i..].chars().next().unwrap_or(' ');
        let next = i + ch.len_utf8();
        after_dot = ch == '.';
        let is_ws = ch.is_whitespace();
        let color = if matches!(ch, '{' | '}' | '(' | ')' | '[' | ']' | '=' | ',' | '.') {
            Color32::from_rgb(156, 166, 182)
        } else {
            Color32::from_rgb(210, 216, 226)
        };
        push(job, &line[i..next], color, !is_ws);
        i = next;
    }
}

#[cfg(test)]
mod tests {
    use rackkit::lua::Plugin;

    use super::{compute_auto_indent, cursor_line_col, TEMPLATES};

    #[test]
    fn starter_templates_match_expected_validity() {
        for tpl in TEMPLATES {
            let res = Plugin::load(tpl.source);
            if tpl.name.contains("Broken") {
                assert!(res.is_err(), "broken demo template should be refused");
            } else {
                assert!(res.is_ok(), "template '{}' failed: {res:?}", tpl.name);
            }
        }
    }

    #[test]
    fn auto_indent_and_cursor_tracking_work() {
        let s = "function build(g, ctx)\n  if true then";
        assert_eq!(compute_auto_indent(s, s.chars().count()), "    ");
        assert_eq!(cursor_line_col(s, s.chars().count()), (2, 15));
    }
}
