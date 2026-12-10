// SPDX-License-Identifier: MPL-2.0

//! Custom `egui::Painter` audio visualizations: stereo dBFS meters, triggered oscilloscope,
//! logarithmic FFT spectrum, scrolling loudness/gain/stereo timelines, dBFS distribution
//! histogram, 31-band 1/3-octave EQ diff bars, and GPU-textured log-frequency spectrogram.

use std::collections::VecDeque;

use egui::{
    Align2, Color32, ColorImage, CornerRadius, FontId, Pos2, Rect, Sense, Shape, Stroke,
    TextureHandle, TextureOptions, Ui, Vec2,
};

use crate::telemetry::{
    ChannelMeter, LevelHistogram, TelemetryAnalyzer, FFT_SIZE, FLOOR_DB, HISTORY_RATE_HZ,
    HIST_BINS, HIST_MIN_DB, ISO_BANDS_HZ, SPECTRO_COLS, SPECTRO_ROWS,
};

const METER_MIN_DB: f32 = -60.0;
const METER_MAX_DB: f32 = 6.0;

const BG_CANVAS: Color32 = Color32::from_rgb(17, 20, 25);
const GRID_COLOR: Color32 = Color32::from_rgb(38, 44, 54);
const GRID_ZERO: Color32 = Color32::from_rgb(66, 74, 88);
const DRY_COLOR: Color32 = Color32::from_rgba_premultiplied(110, 165, 230, 155);
const DRY_FILL: Color32 = Color32::from_rgba_premultiplied(19, 32, 47, 54);
const WET_L_COLOR: Color32 = Color32::from_rgb(76, 224, 178);
const WET_FILL: Color32 = Color32::from_rgba_premultiplied(37, 111, 88, 130);
const WET_R_COLOR: Color32 = Color32::from_rgb(245, 196, 86);
const BOOST_COLOR: Color32 = Color32::from_rgba_premultiplied(49, 150, 110, 175);
const CUT_COLOR: Color32 = Color32::from_rgba_premultiplied(166, 81, 63, 175);
const PEAK_HOLD_COLOR: Color32 = Color32::from_rgba_premultiplied(245, 175, 76, 155);
const CLIP_COLOR: Color32 = Color32::from_rgb(242, 78, 86);
const LABEL_DIM: Color32 = Color32::from_rgb(108, 118, 134);
const LABEL_TITLE: Color32 = Color32::from_rgb(165, 176, 192);

/// Selectable visualization mode for each of the two bottom analyzer panes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AnalyzerView {
    /// Scrolling Dry vs Wet RMS/Peak loudness timeline with shaded boost/cut ribbon.
    LevelHistory,
    /// Dual scrolling timeline: `Wet − Dry` gain delta (dB) + Stereo Width & Correlation.
    GainStereoHistory,
    /// Rolling dBFS loudness distribution histogram (Dry vs Wet, medians & crest factor).
    LevelHistogram,
    /// 31-band ISO 1/3-octave `Wet − Dry` EQ transfer bar histogram with peak hold.
    EqDiff,
    /// Scrolling log-frequency waterfall (Wet dBFS or `Wet − Dry` spectral delta).
    Spectrogram,
    /// 2048-pt Hann FFT log-frequency spectrum.
    Spectrum,
    /// Triggered time-domain waveform scope.
    Scope,
}

impl AnalyzerView {
    pub(crate) const ALL: [AnalyzerView; 7] = [
        AnalyzerView::LevelHistory,
        AnalyzerView::GainStereoHistory,
        AnalyzerView::LevelHistogram,
        AnalyzerView::EqDiff,
        AnalyzerView::Spectrogram,
        AnalyzerView::Spectrum,
        AnalyzerView::Scope,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::LevelHistory => "History",
            Self::GainStereoHistory => "Δ Gain & Stereo",
            Self::LevelHistogram => "Histogram",
            Self::EqDiff => "EQ Diff",
            Self::Spectrogram => "Spectrogram",
            Self::Spectrum => "Spectrum",
            Self::Scope => "Scope",
        }
    }

    pub(crate) fn tooltip(self) -> &'static str {
        match self {
            Self::LevelHistory => "Scrolling Dry vs Wet loudness & peaks over time",
            Self::GainStereoHistory => {
                "Scrolling Wet−Dry gain delta (dB) and Stereo Width / Phase Correlation over time"
            }
            Self::LevelHistogram => {
                "Rolling dBFS loudness distribution histogram (Dry vs Wet, medians & crest factor)"
            }
            Self::EqDiff => "31-band 1/3-octave Wet−Dry spectral transfer bar histogram (±18 dB)",
            Self::Spectrogram => {
                "Scrolling log-frequency waterfall over time (toggle Diff for Wet−Dry delta)"
            }
            Self::Spectrum => "Instantaneous 2048-pt Hann FFT magnitude spectrum",
            Self::Scope => "Triggered time-domain waveform oscilloscope",
        }
    }

    pub(crate) fn uses_history_span(self) -> bool {
        matches!(self, Self::LevelHistory | Self::GainStereoHistory)
    }
}

/// Oscilloscope display options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScopeOptions {
    pub(crate) window_frames: usize,
    pub(crate) trigger_enabled: bool,
    pub(crate) show_dry: bool,
    pub(crate) show_right: bool,
}

impl Default for ScopeOptions {
    fn default() -> Self {
        Self {
            window_frames: 512,
            trigger_enabled: true,
            show_dry: true,
            show_right: true,
        }
    }
}

/// Shared display options for spectrum, spectrogram, and over-time history views.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AnalyzerOptions {
    pub(crate) show_dry: bool,
    pub(crate) show_peak_hold: bool,
    pub(crate) spectro_diff_mode: bool,
    pub(crate) history_seconds: usize,
}

impl Default for AnalyzerOptions {
    fn default() -> Self {
        Self {
            show_dry: true,
            show_peak_hold: true,
            spectro_diff_mode: false,
            history_seconds: 10,
        }
    }
}

/// Cached GPU texture for fast spectrogram rendering.
#[derive(Default)]
pub(crate) struct SpectrogramCache {
    texture: Option<TextureHandle>,
    last_revision: u64,
    last_diff_mode: bool,
}

/// Dispatches rendering for a single analyzer pane.
pub(crate) fn draw_analyzer_pane(
    ui: &mut Ui,
    view: AnalyzerView,
    telemetry: &TelemetryAnalyzer,
    scope_opts: ScopeOptions,
    opts: AnalyzerOptions,
    spectro_cache: &mut SpectrogramCache,
    sample_rate: u32,
) {
    match view {
        AnalyzerView::LevelHistory => draw_level_history(ui, telemetry, opts),
        AnalyzerView::GainStereoHistory => draw_gain_stereo_history(ui, telemetry, opts),
        AnalyzerView::LevelHistogram => draw_level_histogram(ui, telemetry, opts),
        AnalyzerView::EqDiff => draw_eq_diff(ui, telemetry, opts, sample_rate),
        AnalyzerView::Spectrogram => {
            draw_spectrogram(ui, telemetry, opts, spectro_cache, sample_rate);
        }
        AnalyzerView::Spectrum => draw_spectrum(ui, telemetry, opts, sample_rate),
        AnalyzerView::Scope => draw_oscilloscope(ui, telemetry, scope_opts, sample_rate),
    }
}

/// Draws vertical Input (Dry) and Output (Wet) stereo dBFS meters with peak hold and clip badges.
/// Returns `true` if the user clicked to clear clip/peak alerts.
pub(crate) fn draw_stereo_meters(ui: &mut Ui, telemetry: &TelemetryAnalyzer) -> bool {
    let mut cleared = false;
    let height = ui.available_height().clamp(150.0, 360.0);
    let desired = Vec2::new(152.0, height);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    if resp.clicked() {
        cleared = true;
    }

    let painter = ui.painter_at(rect);
    paint_panel_bg(&painter, rect);

    let top_pad = 22.0;
    let bottom_pad = 26.0;
    let meter_top = rect.top() + top_pad;
    let meter_bottom = rect.bottom() - bottom_pad;
    let meter_h = (meter_bottom - meter_top).max(40.0);

    painter.text(
        Pos2::new(rect.left() + 34.0, rect.top() + 11.0),
        Align2::CENTER_CENTER,
        "DRY",
        FontId::monospace(10.0),
        Color32::from_rgb(140, 175, 220),
    );
    painter.text(
        Pos2::new(rect.right() - 34.0, rect.top() + 11.0),
        Align2::CENTER_CENTER,
        "WET",
        FontId::monospace(10.0),
        WET_L_COLOR,
    );

    let scale_x = rect.center().x;
    for db in [6, 0, -6, -12, -24, -36, -48, -60] {
        let y = db_to_y(db as f32, meter_top, meter_h, METER_MIN_DB, METER_MAX_DB);
        let color = if db == 0 {
            Color32::from_rgb(230, 150, 100)
        } else {
            LABEL_DIM
        };
        painter.text(
            Pos2::new(scale_x, y),
            Align2::CENTER_CENTER,
            format!("{db}"),
            FontId::monospace(9.0),
            color,
        );
    }

    let bar_w = 16.0;
    let bars = [
        (rect.left() + 14.0, &telemetry.dry_meter.left, "L"),
        (rect.left() + 34.0, &telemetry.dry_meter.right, "R"),
        (rect.right() - 50.0, &telemetry.wet_meter.left, "L"),
        (rect.right() - 30.0, &telemetry.wet_meter.right, "R"),
    ];

    for (x, meter, ch_label) in bars {
        let bar_rect = Rect::from_min_size(Pos2::new(x, meter_top), Vec2::new(bar_w, meter_h));
        draw_single_meter(&painter, bar_rect, meter);
        painter.text(
            Pos2::new(bar_rect.center().x, meter_bottom + 8.0),
            Align2::CENTER_CENTER,
            ch_label,
            FontId::monospace(9.5),
            Color32::from_rgb(145, 154, 168),
        );
    }

    let wet_peak = telemetry
        .wet_meter
        .left
        .peak_db
        .max(telemetry.wet_meter.right.peak_db);
    let summary = if telemetry.non_finite_alert {
        "NaN / Inf!".to_string()
    } else if telemetry.wet_meter.clipped() {
        format!("CLIP {wet_peak:+.1} dB")
    } else if wet_peak <= FLOOR_DB + 0.5 {
        "-inf dB".to_string()
    } else {
        format!("{wet_peak:+.1} dBFS")
    };
    let summary_color = if telemetry.non_finite_alert || telemetry.wet_meter.clipped() {
        CLIP_COLOR
    } else {
        Color32::from_rgb(175, 184, 198)
    };
    painter.text(
        Pos2::new(rect.center().x, rect.bottom() - 7.0),
        Align2::CENTER_CENTER,
        summary,
        FontId::monospace(9.5),
        summary_color,
    );

    resp.on_hover_text("Click meters to clear clip / peak-hold indicators");
    cleared
}

/// Draws a full-width horizontal stereo Dry/Wet dBFS meter strip for compact/mobile viewports.
/// Returns `true` if the user tapped to clear clip/peak alerts.
pub(crate) fn draw_stereo_meters_horizontal(ui: &mut Ui, telemetry: &TelemetryAnalyzer) -> bool {
    let width = ui.available_width().max(160.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 64.0), Sense::click());
    let painter = ui.painter_at(rect);
    paint_panel_bg(&painter, rect);

    let wet_peak = telemetry
        .wet_meter
        .left
        .peak_db
        .max(telemetry.wet_meter.right.peak_db);
    let summary = if telemetry.non_finite_alert {
        "NaN / Inf!".to_string()
    } else if telemetry.wet_meter.clipped() {
        format!("CLIP {wet_peak:+.1} dB")
    } else if wet_peak <= FLOOR_DB + 0.5 {
        "-inf dB".to_string()
    } else {
        format!("{wet_peak:+.1} dBFS")
    };
    let summary_color = if telemetry.non_finite_alert || telemetry.wet_meter.clipped() {
        CLIP_COLOR
    } else {
        Color32::from_rgb(175, 184, 198)
    };

    painter.text(
        Pos2::new(rect.left() + 8.0, rect.top() + 9.0),
        Align2::LEFT_CENTER,
        "DRY / WET METERS",
        FontId::monospace(9.0),
        LABEL_TITLE,
    );
    painter.text(
        Pos2::new(rect.right() - 8.0, rect.top() + 9.0),
        Align2::RIGHT_CENTER,
        summary,
        FontId::monospace(9.5),
        summary_color,
    );

    let bar_left = rect.left() + 42.0;
    let bar_right = rect.right() - 8.0;
    let bar_w = (bar_right - bar_left).max(40.0);
    let bar_h = 6.0;
    let rows = [
        (
            rect.top() + 18.0,
            "DRY L",
            Color32::from_rgb(140, 175, 220),
            &telemetry.dry_meter.left,
        ),
        (
            rect.top() + 26.0,
            "DRY R",
            Color32::from_rgb(140, 175, 220),
            &telemetry.dry_meter.right,
        ),
        (
            rect.top() + 36.0,
            "WET L",
            WET_L_COLOR,
            &telemetry.wet_meter.left,
        ),
        (
            rect.top() + 44.0,
            "WET R",
            WET_L_COLOR,
            &telemetry.wet_meter.right,
        ),
    ];

    for (y, label, lbl_color, meter) in rows {
        painter.text(
            Pos2::new(bar_left - 4.0, y + bar_h * 0.5),
            Align2::RIGHT_CENTER,
            label,
            FontId::monospace(8.5),
            lbl_color,
        );
        let bar_rect = Rect::from_min_size(Pos2::new(bar_left, y), Vec2::new(bar_w, bar_h));
        draw_single_meter_horizontal(&painter, bar_rect, meter);
    }

    let scale_y = rect.bottom() - 6.0;
    for db in [-60, -36, -24, -12, -6, 0, 6] {
        let x = db_to_x(db as f32, bar_left, bar_w, METER_MIN_DB, METER_MAX_DB);
        let color = if db == 0 {
            Color32::from_rgb(230, 150, 100)
        } else {
            LABEL_DIM
        };
        let align = if db == -60 {
            Align2::LEFT_CENTER
        } else if db == 6 {
            Align2::RIGHT_CENTER
        } else {
            Align2::CENTER_CENTER
        };
        painter.text(
            Pos2::new(x, scale_y),
            align,
            format!("{db}"),
            FontId::monospace(8.5),
            color,
        );
    }

    let clicked = resp.clicked();
    resp.on_hover_text("Tap meters to clear clip / peak-hold indicators");
    clicked
}

/// Draws a tiny live Wet L/R stereo meter pill for the compact mobile top bar.
pub(crate) fn draw_mini_stereo_meter(ui: &mut Ui, telemetry: &TelemetryAnalyzer) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(42.0, 26.0), Sense::click());
    let painter = ui.painter_at(rect);
    let border = if telemetry.non_finite_alert || telemetry.wet_meter.clipped() {
        CLIP_COLOR
    } else if resp.hovered() {
        Color32::from_rgb(76, 172, 150)
    } else {
        GRID_COLOR
    };
    painter.rect_filled(rect, CornerRadius::same(4), BG_CANVAS);
    painter.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0_f32, border),
        egui::StrokeKind::Inside,
    );

    let inner = rect.shrink2(Vec2::new(4.0, 5.0));
    let bar_h = 6.0;
    let l_rect = Rect::from_min_size(inner.min, Vec2::new(inner.width(), bar_h));
    let r_rect = Rect::from_min_size(
        Pos2::new(inner.left(), inner.bottom() - bar_h),
        Vec2::new(inner.width(), bar_h),
    );
    draw_single_meter_horizontal(&painter, l_rect, &telemetry.wet_meter.left);
    draw_single_meter_horizontal(&painter, r_rect, &telemetry.wet_meter.right);
    resp
}

fn draw_single_meter_horizontal(painter: &egui::Painter, rect: Rect, meter: &ChannelMeter) {
    painter.rect_filled(rect, CornerRadius::same(1), Color32::from_rgb(26, 30, 37));

    let zero_x = db_to_x(0.0, rect.left(), rect.width(), METER_MIN_DB, METER_MAX_DB);
    painter.line_segment(
        [
            Pos2::new(zero_x, rect.top()),
            Pos2::new(zero_x, rect.bottom()),
        ],
        Stroke::new(1.0_f32, Color32::from_rgb(120, 74, 52)),
    );

    if meter.peak_db > METER_MIN_DB {
        let peak_x = db_to_x(
            meter.peak_db,
            rect.left(),
            rect.width(),
            METER_MIN_DB,
            METER_MAX_DB,
        );
        let peak_rect = Rect::from_min_max(
            Pos2::new(rect.left(), rect.top() + 0.5),
            Pos2::new(peak_x, rect.bottom() - 0.5),
        );
        painter.rect_filled(
            peak_rect,
            CornerRadius::ZERO,
            meter_color(meter.peak_db, 140),
        );
    }

    if meter.rms_db > METER_MIN_DB {
        let rms_x = db_to_x(
            meter.rms_db,
            rect.left(),
            rect.width(),
            METER_MIN_DB,
            METER_MAX_DB,
        );
        let rms_rect = Rect::from_min_max(
            Pos2::new(rect.left(), rect.top() + 1.0),
            Pos2::new(rms_x, rect.bottom() - 1.0),
        );
        painter.rect_filled(rms_rect, CornerRadius::ZERO, meter_color(meter.rms_db, 240));
    }

    if meter.hold_db > METER_MIN_DB {
        let hold_x = db_to_x(
            meter.hold_db,
            rect.left(),
            rect.width(),
            METER_MIN_DB,
            METER_MAX_DB,
        );
        painter.line_segment(
            [
                Pos2::new(hold_x, rect.top() + 0.5),
                Pos2::new(hold_x, rect.bottom() - 0.5),
            ],
            Stroke::new(1.6_f32, meter_color(meter.hold_db, 255)),
        );
    }

    if meter.clipped {
        let cap = Rect::from_min_size(
            Pos2::new(rect.right() - 3.0, rect.top()),
            Vec2::new(3.0, rect.height()),
        );
        painter.rect_filled(cap, CornerRadius::same(1), CLIP_COLOR);
    }
}

fn draw_single_meter(painter: &egui::Painter, rect: Rect, meter: &ChannelMeter) {
    painter.rect_filled(rect, CornerRadius::same(2), Color32::from_rgb(26, 30, 37));

    let zero_y = db_to_y(0.0, rect.top(), rect.height(), METER_MIN_DB, METER_MAX_DB);
    painter.line_segment(
        [
            Pos2::new(rect.left(), zero_y),
            Pos2::new(rect.right(), zero_y),
        ],
        Stroke::new(1.0_f32, Color32::from_rgb(120, 74, 52)),
    );

    if meter.peak_db > METER_MIN_DB {
        let peak_y = db_to_y(
            meter.peak_db,
            rect.top(),
            rect.height(),
            METER_MIN_DB,
            METER_MAX_DB,
        );
        let peak_rect = Rect::from_min_max(
            Pos2::new(rect.left() + 1.0, peak_y),
            Pos2::new(rect.right() - 1.0, rect.bottom()),
        );
        painter.rect_filled(
            peak_rect,
            CornerRadius::ZERO,
            meter_color(meter.peak_db, 140),
        );
    }

    if meter.rms_db > METER_MIN_DB {
        let rms_y = db_to_y(
            meter.rms_db,
            rect.top(),
            rect.height(),
            METER_MIN_DB,
            METER_MAX_DB,
        );
        let rms_rect = Rect::from_min_max(
            Pos2::new(rect.left() + 2.0, rms_y),
            Pos2::new(rect.right() - 2.0, rect.bottom()),
        );
        painter.rect_filled(rms_rect, CornerRadius::ZERO, meter_color(meter.rms_db, 240));
    }

    if meter.hold_db > METER_MIN_DB {
        let hold_y = db_to_y(
            meter.hold_db,
            rect.top(),
            rect.height(),
            METER_MIN_DB,
            METER_MAX_DB,
        );
        painter.line_segment(
            [
                Pos2::new(rect.left() + 1.0, hold_y),
                Pos2::new(rect.right() - 1.0, hold_y),
            ],
            Stroke::new(1.8_f32, meter_color(meter.hold_db, 255)),
        );
    }

    if meter.clipped {
        let cap = Rect::from_min_size(rect.min, Vec2::new(rect.width(), 4.0));
        painter.rect_filled(cap, CornerRadius::same(1), CLIP_COLOR);
    }
}

fn meter_color(db: f32, alpha: u8) -> Color32 {
    if db >= 0.0 {
        Color32::from_rgba_unmultiplied(242, 78, 86, alpha)
    } else if db >= -9.0 {
        Color32::from_rgba_unmultiplied(242, 194, 72, alpha)
    } else {
        Color32::from_rgba_unmultiplied(72, 214, 152, alpha)
    }
}

/// Draws a scrolling Dry vs Wet RMS/Peak loudness timeline with boost/reduction shading.
fn draw_level_history(ui: &mut Ui, telemetry: &TelemetryAnalyzer, opts: AnalyzerOptions) {
    let (rect, resp) = allocate_plot_canvas(ui);
    let painter = ui.painter_at(rect);
    paint_panel_bg(&painter, rect);

    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + 34.0, rect.top() + 18.0),
        Pos2::new(rect.right() - 10.0, rect.bottom() - 18.0),
    );
    let min_db = -60.0_f32;
    let max_db = 3.0_f32;

    for db in [0, -6, -12, -24, -36, -48, -60] {
        let y = db_to_y(db as f32, plot.top(), plot.height(), min_db, max_db);
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0_f32, if db == 0 { GRID_ZERO } else { GRID_COLOR }),
        );
        painter.text(
            Pos2::new(plot.left() - 4.0, y),
            Align2::RIGHT_CENTER,
            format!("{db}"),
            FontId::monospace(9.0),
            LABEL_DIM,
        );
    }

    let span_secs = opts.history_seconds.clamp(5, 20);
    let count = ((span_secs as f32 * HISTORY_RATE_HZ) as usize)
        .min(telemetry.history.len())
        .max(2);
    let start = telemetry.history.len() - count;
    draw_time_axis(&painter, plot, span_secs as f32, true);

    let (dry_rms_pts, wet_rms_pts, wet_pk_pts) = collect_level_history_traces(
        &painter, plot, telemetry, start, count, min_db, max_db, opts,
    );

    if opts.show_peak_hold {
        painter.add(Shape::line(
            wet_pk_pts,
            Stroke::new(1.0_f32, PEAK_HOLD_COLOR),
        ));
    }
    if opts.show_dry {
        painter.add(Shape::line(dry_rms_pts, Stroke::new(1.3_f32, DRY_COLOR)));
    }
    painter.add(Shape::line(wet_rms_pts, Stroke::new(1.8_f32, WET_L_COLOR)));

    painter.text(
        Pos2::new(plot.left() + 4.0, rect.top() + 4.0),
        Align2::LEFT_TOP,
        format!("LEVEL HISTORY  {span_secs}s"),
        FontId::monospace(10.0),
        LABEL_TITLE,
    );

    if let Some(pos) = resp.hover_pos().filter(|p| plot.contains(*p)) {
        let t = ((pos.x - plot.left()) / plot.width()).clamp(0.0, 1.0);
        let idx = start + ((t * (count - 1) as f32).round() as usize).min(count - 1);
        let pt = telemetry.history[idx];
        painter.line_segment(
            [
                Pos2::new(pos.x, plot.top()),
                Pos2::new(pos.x, plot.bottom()),
            ],
            Stroke::new(0.8_f32, Color32::from_rgb(100, 112, 130)),
        );
        let readout = format!(
            "Dry {:+.1} | Wet {:+.1} | Δ {:+.1} dB",
            pt.dry_rms_db, pt.wet_rms_db, pt.gain_delta_db
        );
        painter.text(
            Pos2::new(plot.right() - 4.0, rect.top() + 4.0),
            Align2::RIGHT_TOP,
            readout,
            FontId::monospace(9.5),
            Color32::from_rgb(224, 232, 242),
        );
    } else {
        let legend = if rect.width() < 430.0 {
            "Wet / Peak / Dry"
        } else {
            "Wet RMS / Peak / Dry (green=boost, red=cut)"
        };
        painter.text(
            Pos2::new(plot.right() - 4.0, rect.top() + 4.0),
            Align2::RIGHT_TOP,
            legend,
            FontId::monospace(9.0),
            LABEL_DIM,
        );
    }
}

#[expect(clippy::too_many_arguments, reason = "level history plot helper")]
fn collect_level_history_traces(
    painter: &egui::Painter,
    plot: Rect,
    telemetry: &TelemetryAnalyzer,
    start: usize,
    count: usize,
    min_db: f32,
    max_db: f32,
    opts: AnalyzerOptions,
) -> (Vec<Pos2>, Vec<Pos2>, Vec<Pos2>) {
    let max_pts = (plot.width() as usize / 2).clamp(64, 240);
    let buckets = phase_locked_buckets(telemetry.history_seq, count, max_pts);
    let step_x = plot.width() / (count - 1).max(1) as f32;

    let mut dry_rms_pts = Vec::with_capacity(buckets.len());
    let mut wet_rms_pts = Vec::with_capacity(buckets.len());
    let mut wet_pk_pts = Vec::with_capacity(buckets.len());

    for (i, end) in buckets {
        let bucket_len = (end - i).max(1);
        let mut dry_sum = 0.0_f32;
        let mut wet_sum = 0.0_f32;
        let mut pk_max = f32::NEG_INFINITY;
        for k in i..end {
            let pt = telemetry.history[start + k];
            dry_sum += pt.dry_rms_db;
            wet_sum += pt.wet_rms_db;
            pk_max = pk_max.max(pt.wet_peak_db);
        }
        let inv = 1.0 / bucket_len as f32;
        let dry_y = db_to_y(dry_sum * inv, plot.top(), plot.height(), min_db, max_db);
        let wet_y = db_to_y(wet_sum * inv, plot.top(), plot.height(), min_db, max_db);
        let pk_y = db_to_y(pk_max, plot.top(), plot.height(), min_db, max_db);

        let x_left = plot.left() + i as f32 * step_x;
        let x_right = (plot.left() + end as f32 * step_x).min(plot.right());
        let x_mid = plot.left() + ((i + end - 1) as f32 * 0.5) * step_x;

        if opts.show_dry && (dry_y - wet_y).abs() > 0.8 {
            let color = if wet_y < dry_y {
                Color32::from_rgba_unmultiplied(72, 220, 165, 62)
            } else {
                Color32::from_rgba_unmultiplied(242, 118, 92, 74)
            };
            let top_y = dry_y.min(wet_y);
            let bot_y = dry_y.max(wet_y);
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(x_left, top_y),
                    Pos2::new(x_right.max(x_left + 1.0), bot_y),
                ),
                CornerRadius::ZERO,
                color,
            );
        }

        dry_rms_pts.push(Pos2::new(x_mid, dry_y));
        wet_rms_pts.push(Pos2::new(x_mid, wet_y));
        wet_pk_pts.push(Pos2::new(x_mid, pk_y));
    }

    (dry_rms_pts, wet_rms_pts, wet_pk_pts)
}

/// Partition `0..count` into decimation buckets phase-locked to `history_seq` so every
/// interior bucket always aggregates the exact same samples as history scrolls left.
fn phase_locked_buckets(history_seq: u64, count: usize, max_pts: usize) -> Vec<(usize, usize)> {
    if count == 0 {
        return Vec::new();
    }
    let stride = (count / max_pts.max(1)).max(1);
    let abs_start = history_seq.wrapping_sub(count as u64);
    let rem = (abs_start % stride as u64) as usize;
    let first_len = if stride == 1 {
        1
    } else {
        (stride - rem).min(count)
    };

    let mut out = Vec::with_capacity(count / stride + 2);
    let mut i = 0usize;
    let mut next_len = first_len;
    while i < count {
        let end = (i + next_len).min(count);
        out.push((i, end));
        i = end;
        next_len = stride;
    }
    out
}

/// Draws a dual scrolling timeline: `Wet − Dry` gain delta (top) and Stereo Width/Correlation (bottom).
fn draw_gain_stereo_history(ui: &mut Ui, telemetry: &TelemetryAnalyzer, opts: AnalyzerOptions) {
    let (rect, resp) = allocate_plot_canvas(ui);
    let painter = ui.painter_at(rect);
    paint_panel_bg(&painter, rect);

    let inner = Rect::from_min_max(
        Pos2::new(rect.left() + 34.0, rect.top() + 18.0),
        Pos2::new(rect.right() - 10.0, rect.bottom() - 16.0),
    );
    let gap = 10.0;
    let top_h = ((inner.height() - gap) * 0.56).max(32.0);
    let top_plot = Rect::from_min_size(inner.min, Vec2::new(inner.width(), top_h));
    let bot_plot = Rect::from_min_max(Pos2::new(inner.left(), top_plot.bottom() + gap), inner.max);

    let span_secs = opts.history_seconds.clamp(5, 20);
    let count = ((span_secs as f32 * HISTORY_RATE_HZ) as usize)
        .min(telemetry.history.len())
        .max(2);
    let start = telemetry.history.len() - count;

    draw_gain_delta_subplot(&painter, top_plot, telemetry, start, count);
    draw_stereo_width_subplot(&painter, bot_plot, telemetry, start, count, opts.show_dry);

    let title = if rect.width() < 460.0 {
        format!("Δ GAIN & STEREO {span_secs}s")
    } else {
        format!("Δ GAIN (dB) & STEREO WIDTH  {span_secs}s")
    };
    painter.text(
        Pos2::new(inner.left() + 4.0, rect.top() + 4.0),
        Align2::LEFT_TOP,
        title,
        FontId::monospace(10.0),
        LABEL_TITLE,
    );

    if let Some(pos) = resp.hover_pos().filter(|p| inner.contains(*p)) {
        let t = ((pos.x - inner.left()) / inner.width()).clamp(0.0, 1.0);
        let idx = start + ((t * (count - 1) as f32).round() as usize).min(count - 1);
        let pt = telemetry.history[idx];
        painter.line_segment(
            [
                Pos2::new(pos.x, inner.top()),
                Pos2::new(pos.x, inner.bottom()),
            ],
            Stroke::new(0.8_f32, Color32::from_rgb(100, 112, 130)),
        );
        painter.text(
            Pos2::new(inner.right() - 4.0, rect.top() + 4.0),
            Align2::RIGHT_TOP,
            format!(
                "Δ {:+.1} dB | Width {:.0}% (Dry {:.0}%) | Corr {:+.2}",
                pt.gain_delta_db,
                pt.wet_width * 100.0,
                pt.dry_width * 100.0,
                pt.wet_corr
            ),
            FontId::monospace(9.5),
            Color32::from_rgb(224, 232, 242),
        );
    } else {
        let legend = if rect.width() < 460.0 {
            "W=Gold Dry=Blue Corr=Viol"
        } else {
            "Gold=Wet Width  Blue=Dry Width  Violet=Phase Corr"
        };
        painter.text(
            Pos2::new(inner.right() - 4.0, rect.top() + 4.0),
            Align2::RIGHT_TOP,
            legend,
            FontId::monospace(8.8),
            LABEL_DIM,
        );
    }
}

/// Draws a rolling dBFS loudness distribution histogram comparing Dry vs Wet.
fn draw_level_histogram(ui: &mut Ui, telemetry: &TelemetryAnalyzer, opts: AnalyzerOptions) {
    let (rect, resp) = allocate_plot_canvas(ui);
    let painter = ui.painter_at(rect);
    paint_panel_bg(&painter, rect);

    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + 14.0, rect.top() + 20.0),
        Pos2::new(rect.right() - 12.0, rect.bottom() - 20.0),
    );

    // X-axis grid ticks (-60 dBFS .. 0 dBFS)
    for db in [-60, -48, -36, -24, -18, -12, -6, 0] {
        let t = ((db as f32 - HIST_MIN_DB) / HIST_BINS as f32).clamp(0.0, 1.0);
        let x = plot.left() + t * plot.width();
        painter.line_segment(
            [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
            Stroke::new(1.0_f32, if db == 0 { GRID_ZERO } else { GRID_COLOR }),
        );
        painter.text(
            Pos2::new(x, plot.bottom() + 4.0),
            Align2::CENTER_TOP,
            format!("{db}"),
            FontId::monospace(9.0),
            LABEL_DIM,
        );
    }
    painter.line_segment(
        [
            Pos2::new(plot.left(), plot.bottom()),
            Pos2::new(plot.right(), plot.bottom()),
        ],
        Stroke::new(1.0_f32, GRID_ZERO),
    );

    let hist = &telemetry.histogram;
    draw_histogram_bars(&painter, plot, hist, opts.show_dry);

    let hist_title = if rect.width() < 430.0 {
        "HISTOGRAM (dBFS)"
    } else {
        "LEVEL HISTOGRAM  (dBFS)"
    };
    painter.text(
        Pos2::new(plot.left() + 2.0, rect.top() + 4.0),
        Align2::LEFT_TOP,
        hist_title,
        FontId::monospace(10.0),
        LABEL_TITLE,
    );

    let right_text = if let Some(pos) = resp.hover_pos().filter(|p| plot.contains(*p)) {
        let t = ((pos.x - plot.left()) / plot.width()).clamp(0.0, 0.999);
        let bin = (t * HIST_BINS as f32) as usize;
        let db = HIST_MIN_DB + bin as f32;
        format!("Bin {db:.0}..{:.0} dBFS", db + 1.0)
    } else {
        let med_str = match (
            LevelHistogram::median_db(&hist.dry_bins),
            LevelHistogram::median_db(&hist.wet_bins),
        ) {
            (Some(d), Some(w)) if rect.width() < 430.0 => {
                format!("Med {d:.0}/{w:.0} dB")
            }
            (Some(d), Some(w)) => format!(
                "Med Dry {d:.1} / Wet {w:.1} dB  |  Crest {:.1} -> {:.1} dB",
                hist.dry_crest_db, hist.wet_crest_db
            ),
            _ if rect.width() < 430.0 => "Dry (blue) vs Wet (teal)".to_string(),
            _ => "Dry (blue) vs Wet (teal)  |  Gold = Wet median".to_string(),
        };
        med_str
    };
    painter.text(
        Pos2::new(plot.right() - 2.0, rect.top() + 4.0),
        Align2::RIGHT_TOP,
        right_text,
        FontId::monospace(9.3),
        Color32::from_rgb(206, 216, 230),
    );
}

/// Draws a 31-band ISO 1/3-octave `Wet − Dry` spectral delta bar histogram (`±18 dB`).
fn draw_eq_diff(
    ui: &mut Ui,
    telemetry: &TelemetryAnalyzer,
    opts: AnalyzerOptions,
    sample_rate: u32,
) {
    let (rect, resp) = allocate_plot_canvas(ui);
    let painter = ui.painter_at(rect);
    paint_panel_bg(&painter, rect);

    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + 34.0, rect.top() + 18.0),
        Pos2::new(rect.right() - 10.0, rect.bottom() - 20.0),
    );

    for db in [18, 12, 6, 0, -6, -12, -18] {
        let y = db_to_y(db as f32, plot.top(), plot.height(), -18.0, 18.0);
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0_f32, if db == 0 { GRID_ZERO } else { GRID_COLOR }),
        );
        if db % 6 == 0 {
            painter.text(
                Pos2::new(plot.left() - 4.0, y),
                Align2::RIGHT_CENTER,
                format!("{db:+}"),
                FontId::monospace(8.5),
                LABEL_DIM,
            );
        }
    }

    let max_hz = (sample_rate.max(2000) as f32 * 0.5).min(20_000.0);
    let zero_y = db_to_y(0.0, plot.top(), plot.height(), -18.0, 18.0);
    let bands = ISO_BANDS_HZ.len();
    let step = plot.width() / bands as f32;

    for (i, &hz) in ISO_BANDS_HZ.iter().enumerate() {
        let x0 = plot.left() + i as f32 * step + 1.0;
        let x1 = (x0 + step - 2.0).max(x0 + 2.0);
        if hz <= max_hz {
            let diff = telemetry.band_diff_db[i];
            let y = db_to_y(diff, plot.top(), plot.height(), -18.0, 18.0);
            let color = if diff >= 0.0 { BOOST_COLOR } else { CUT_COLOR };
            if (y - zero_y).abs() >= 0.8 {
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(x0, y.min(zero_y)), Pos2::new(x1, y.max(zero_y))),
                    CornerRadius::same(1),
                    color,
                );
            }
            if opts.show_peak_hold {
                let pk = telemetry.band_diff_peak_db[i];
                if pk.abs() >= 0.5 {
                    let py = db_to_y(pk, plot.top(), plot.height(), -18.0, 18.0);
                    painter.line_segment(
                        [Pos2::new(x0, py), Pos2::new(x1, py)],
                        Stroke::new(1.5_f32, PEAK_HOLD_COLOR),
                    );
                }
            }
        }

        // Label key ISO bands along bottom
        if matches!(i, 0 | 4 | 7 | 10 | 14 | 17 | 20 | 23 | 26 | 29) {
            let lbl = if hz >= 1000.0 {
                format!("{}k", (hz / 1000.0).round() as i32)
            } else {
                format!("{}", hz.round() as i32)
            };
            painter.text(
                Pos2::new(f32::midpoint(x0, x1), plot.bottom() + 4.0),
                Align2::CENTER_TOP,
                lbl,
                FontId::monospace(8.5),
                LABEL_DIM,
            );
        }
    }

    painter.text(
        Pos2::new(plot.left() + 4.0, rect.top() + 4.0),
        Align2::LEFT_TOP,
        "EQ DIFF  (Wet − Dry, 1/3 oct)",
        FontId::monospace(10.0),
        LABEL_TITLE,
    );

    if let Some(pos) = resp.hover_pos().filter(|p| plot.contains(*p)) {
        let idx = (((pos.x - plot.left()) / step) as usize).min(bands - 1);
        let hz = ISO_BANDS_HZ[idx];
        let diff = telemetry.band_diff_db[idx];
        let peak = telemetry.band_diff_peak_db[idx];
        let hz_str = if hz >= 1000.0 {
            format!("{:.1} kHz", hz / 1000.0)
        } else {
            format!("{hz:.0} Hz")
        };
        painter.text(
            Pos2::new(plot.right() - 4.0, rect.top() + 4.0),
            Align2::RIGHT_TOP,
            format!("{hz_str}  {diff:+.1} dB  (pk {peak:+.1})"),
            FontId::monospace(9.5),
            Color32::from_rgb(225, 232, 242),
        );
    } else {
        let legend = if rect.width() < 430.0 {
            "Boost / Cut"
        } else {
            "Green = Boost  Coral = Cut"
        };
        painter.text(
            Pos2::new(plot.right() - 4.0, rect.top() + 4.0),
            Align2::RIGHT_TOP,
            legend,
            FontId::monospace(9.0),
            LABEL_DIM,
        );
    }
}

/// Draws a scrolling GPU-textured log-frequency spectrogram (`20 Hz – 20 kHz` over ~8 s).
fn draw_spectrogram(
    ui: &mut Ui,
    telemetry: &TelemetryAnalyzer,
    opts: AnalyzerOptions,
    cache: &mut SpectrogramCache,
    sample_rate: u32,
) {
    let (rect, resp) = allocate_plot_canvas(ui);
    let painter = ui.painter_at(rect);
    paint_panel_bg(&painter, rect);

    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + 36.0, rect.top() + 18.0),
        Pos2::new(rect.right() - 10.0, rect.bottom() - 18.0),
    );

    // Lazily upload texture only when a new spectrogram column arrives or mode flips.
    let needs_upload = cache.texture.is_none()
        || cache.last_revision != telemetry.spectro_revision
        || cache.last_diff_mode != opts.spectro_diff_mode;
    if needs_upload {
        let image = build_spectrogram_image(telemetry, opts.spectro_diff_mode);
        if let Some(tex) = &mut cache.texture {
            tex.set(image, TextureOptions::LINEAR);
        } else {
            cache.texture = Some(ui.ctx().load_texture(
                "rackkit_spectrogram",
                image,
                TextureOptions::LINEAR,
            ));
        }
        cache.last_revision = telemetry.spectro_revision;
        cache.last_diff_mode = opts.spectro_diff_mode;
    }

    if let Some(tex) = &cache.texture {
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        painter.image(tex.id(), plot, uv, Color32::WHITE);
    }

    // Frequency axis labels (log 20 Hz .. Nyquist/20 kHz)
    let min_hz = 20.0_f32;
    let max_hz = (sample_rate.max(2000) as f32 * 0.5).min(20_000.0);
    for (hz, lbl) in [
        (50.0_f32, "50"),
        (200.0, "200"),
        (1000.0, "1k"),
        (5000.0, "5k"),
        (15_000.0, "15k"),
    ] {
        if hz > max_hz {
            continue;
        }
        let norm = (hz / min_hz).ln() / (max_hz / min_hz).ln();
        let y = plot.bottom() - norm * plot.height();
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(0.7_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 28)),
        );
        painter.text(
            Pos2::new(plot.left() - 4.0, y),
            Align2::RIGHT_CENTER,
            lbl,
            FontId::monospace(8.5),
            LABEL_DIM,
        );
    }

    // Time ticks along bottom (~8 seconds total)
    draw_time_axis(&painter, plot, SPECTRO_COLS as f32 / HISTORY_RATE_HZ, false);

    let mode_tag = if opts.spectro_diff_mode {
        "SPECTROGRAM  Wet − Dry (±18 dB)"
    } else {
        "SPECTROGRAM  Wet (dBFS)"
    };
    painter.text(
        Pos2::new(plot.left() + 4.0, rect.top() + 4.0),
        Align2::LEFT_TOP,
        mode_tag,
        FontId::monospace(10.0),
        LABEL_TITLE,
    );

    if let Some(pos) = resp.hover_pos().filter(|p| plot.contains(*p)) {
        let t_x = ((pos.x - plot.left()) / plot.width()).clamp(0.0, 0.999);
        let t_y = (1.0 - (pos.y - plot.top()) / plot.height()).clamp(0.0, 0.999);
        let hz = min_hz * (max_hz / min_hz).powf(t_y);
        let col = (t_x * SPECTRO_COLS as f32) as usize;
        let row = (t_y * SPECTRO_ROWS as f32) as usize;
        let val_str = if opts.spectro_diff_mode {
            let d = telemetry.spectro_diff[col][row];
            format!("{d:+.1} dB")
        } else {
            let db = telemetry.spectro_wet[col][row];
            format!("{db:.1} dBFS")
        };
        let hz_str = if hz >= 1000.0 {
            format!("{:.2} kHz", hz / 1000.0)
        } else {
            format!("{hz:.0} Hz")
        };
        painter.text(
            Pos2::new(plot.right() - 4.0, rect.top() + 4.0),
            Align2::RIGHT_TOP,
            format!("{hz_str}  {val_str}"),
            FontId::monospace(9.5),
            Color32::from_rgb(225, 232, 242),
        );
    } else {
        let legend = match (opts.spectro_diff_mode, rect.width() < 450.0) {
            (true, true) => "Blue=−  0dB  Grn=+",
            (true, false) => "Blue=Cut  Dark=0dB  Green/Gold=Boost",
            (false, true) => "-84  -36  0 dB",
            (false, false) => "Dark=-84dB  Teal=-36dB  Gold=0dB",
        };
        painter.text(
            Pos2::new(plot.right() - 4.0, rect.top() + 4.0),
            Align2::RIGHT_TOP,
            legend,
            FontId::monospace(8.8),
            LABEL_DIM,
        );
    }
}

fn build_spectrogram_image(telemetry: &TelemetryAnalyzer, diff_mode: bool) -> ColorImage {
    let mut pixels = vec![BG_CANVAS; SPECTRO_COLS * SPECTRO_ROWS];
    let cols = if diff_mode {
        &telemetry.spectro_diff
    } else {
        &telemetry.spectro_wet
    };
    for (x, col) in cols.iter().enumerate().take(SPECTRO_COLS) {
        for (row, &val) in col.iter().enumerate() {
            // Row 0 is 20 Hz (bottom of image), row SPECTRO_ROWS-1 is high freq (top).
            let y = SPECTRO_ROWS - 1 - row;
            pixels[y * SPECTRO_COLS + x] = if diff_mode {
                diff_colormap(val)
            } else {
                magnitude_colormap(val)
            };
        }
    }
    ColorImage {
        size: [SPECTRO_COLS, SPECTRO_ROWS],
        pixels,
    }
}

fn magnitude_colormap(db: f32) -> Color32 {
    let t = ((db + 84.0) / 84.0).clamp(0.0, 1.0);
    if t < 0.25 {
        lerp_color(
            Color32::from_rgb(16, 19, 26),
            Color32::from_rgb(20, 56, 82),
            t / 0.25,
        )
    } else if t < 0.58 {
        lerp_color(
            Color32::from_rgb(20, 56, 82),
            Color32::from_rgb(48, 190, 162),
            (t - 0.25) / 0.33,
        )
    } else if t < 0.85 {
        lerp_color(
            Color32::from_rgb(48, 190, 162),
            Color32::from_rgb(245, 196, 78),
            (t - 0.58) / 0.27,
        )
    } else {
        lerp_color(
            Color32::from_rgb(245, 196, 78),
            Color32::from_rgb(255, 246, 232),
            (t - 0.85) / 0.15,
        )
    }
}

fn diff_colormap(diff_db: f32) -> Color32 {
    let neutral = Color32::from_rgb(19, 22, 28);
    let norm = (diff_db / 14.0).clamp(-1.0, 1.0);
    if norm >= 0.0 {
        if norm < 0.5 {
            lerp_color(neutral, Color32::from_rgb(56, 206, 158), norm * 2.0)
        } else {
            lerp_color(
                Color32::from_rgb(56, 206, 158),
                Color32::from_rgb(250, 214, 96),
                (norm - 0.5) * 2.0,
            )
        }
    } else {
        let n = -norm;
        if n < 0.5 {
            lerp_color(neutral, Color32::from_rgb(56, 134, 224), n * 2.0)
        } else {
            lerp_color(
                Color32::from_rgb(56, 134, 224),
                Color32::from_rgb(235, 96, 128),
                (n - 0.5) * 2.0,
            )
        }
    }
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let u = t.clamp(0.0, 1.0);
    Color32::from_rgb(
        (f32::from(a.r()) + (f32::from(b.r()) - f32::from(a.r())) * u) as u8,
        (f32::from(a.g()) + (f32::from(b.g()) - f32::from(a.g())) * u) as u8,
        (f32::from(a.b()) + (f32::from(b.b()) - f32::from(a.b())) * u) as u8,
    )
}

/// Draws a time-domain oscilloscope overlaying Dry and Wet waveforms.
fn draw_oscilloscope(
    ui: &mut Ui,
    telemetry: &TelemetryAnalyzer,
    opts: ScopeOptions,
    sample_rate: u32,
) {
    let (rect, _resp) = allocate_plot_canvas(ui);
    let painter = ui.painter_at(rect);
    paint_panel_bg(&painter, rect);

    let plot = rect.shrink2(Vec2::new(6.0, 8.0));
    let mid_y = plot.center().y;
    let half_h = plot.height() * 0.45;

    for (amp, color) in [
        (1.0_f32, Color32::from_rgb(108, 44, 48)),
        (0.5_f32, GRID_COLOR),
        (0.0_f32, GRID_ZERO),
        (-0.5_f32, GRID_COLOR),
        (-1.0_f32, Color32::from_rgb(108, 44, 48)),
    ] {
        let y = mid_y - amp * half_h;
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0_f32, color),
        );
    }

    for div in 1..4 {
        let x = plot.left() + plot.width() * (div as f32 / 4.0);
        painter.line_segment(
            [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
            Stroke::new(1.0_f32, GRID_COLOR),
        );
    }

    let count = opts.window_frames.min(telemetry.wet_l.len()).max(16);
    let start = find_scope_start(&telemetry.wet_l, count, opts.trigger_enabled);

    if opts.show_dry {
        paint_waveform(
            &painter,
            plot,
            &telemetry.dry_l,
            start,
            count,
            half_h,
            DRY_COLOR,
            1.2,
        );
    }
    if opts.show_right {
        paint_waveform(
            &painter,
            plot,
            &telemetry.wet_r,
            start,
            count,
            half_h,
            WET_R_COLOR,
            1.2,
        );
    }
    paint_waveform(
        &painter,
        plot,
        &telemetry.wet_l,
        start,
        count,
        half_h,
        WET_L_COLOR,
        1.6,
    );

    let window_ms = count as f32 / sample_rate.max(1) as f32 * 1000.0;
    painter.text(
        Pos2::new(plot.left() + 4.0, plot.top() + 2.0),
        Align2::LEFT_TOP,
        format!("SCOPE  {window_ms:.1} ms"),
        FontId::monospace(10.0),
        LABEL_TITLE,
    );
    painter.text(
        Pos2::new(plot.right() - 4.0, plot.top() + 2.0),
        Align2::RIGHT_TOP,
        "Wet L / Wet R / Dry",
        FontId::monospace(9.5),
        LABEL_DIM,
    );
}

fn find_scope_start(samples: &VecDeque<f32>, count: usize, trigger: bool) -> usize {
    let len = samples.len();
    if len <= count {
        return 0;
    }
    let latest_start = len - count;
    if !trigger {
        return latest_start;
    }
    let search_from = latest_start.saturating_sub(count).max(1);
    for idx in (search_from..=latest_start).rev() {
        if samples[idx - 1] < 0.0 && samples[idx] >= 0.0 {
            return idx;
        }
    }
    latest_start
}

#[expect(
    clippy::too_many_arguments,
    reason = "waveform trace drawing parameters"
)]
fn paint_waveform(
    painter: &egui::Painter,
    plot: Rect,
    samples: &VecDeque<f32>,
    start: usize,
    count: usize,
    half_h: f32,
    color: Color32,
    width: f32,
) {
    if count < 2 || samples.is_empty() {
        return;
    }
    let mid_y = plot.center().y;
    let step = (count / 600).max(1);
    let mut points = Vec::with_capacity(count / step + 2);
    let denom = (count - 1).max(1) as f32;
    let mut i = 0;
    while i < count {
        let sample = samples
            .get(start + i)
            .copied()
            .unwrap_or(0.0)
            .clamp(-1.15, 1.15);
        let x = plot.left() + (i as f32 / denom) * plot.width();
        let y = mid_y - sample * half_h;
        points.push(Pos2::new(x, y));
        i += step;
    }
    if points.len() >= 2 {
        painter.add(Shape::line(points, Stroke::new(width, color)));
    }
}

/// Draws a log-frequency FFT magnitude spectrum (`20 Hz – 20 kHz`, `-90 – 0 dBFS`).
fn draw_spectrum(
    ui: &mut Ui,
    telemetry: &TelemetryAnalyzer,
    opts: AnalyzerOptions,
    sample_rate: u32,
) {
    let (rect, resp) = allocate_plot_canvas(ui);
    let painter = ui.painter_at(rect);
    paint_panel_bg(&painter, rect);

    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + 34.0, rect.top() + 18.0),
        Pos2::new(rect.right() - 10.0, rect.bottom() - 20.0),
    );
    let min_hz = 20.0_f32;
    let max_hz = (sample_rate.max(2000) as f32 * 0.5).min(20_000.0);
    let min_db = FLOOR_DB;
    let max_db = 0.0_f32;

    draw_spectrum_grid(&painter, plot, min_hz, max_hz, min_db, max_db);

    if opts.show_dry {
        paint_spectrum_curve(
            &painter,
            plot,
            &telemetry.dry_spectrum_db,
            sample_rate,
            min_hz,
            max_hz,
            min_db,
            max_db,
            DRY_COLOR,
            1.2,
        );
    }
    if opts.show_peak_hold {
        paint_spectrum_curve(
            &painter,
            plot,
            &telemetry.wet_spectrum_peak_db,
            sample_rate,
            min_hz,
            max_hz,
            min_db,
            max_db,
            PEAK_HOLD_COLOR,
            1.0,
        );
    }
    paint_spectrum_curve(
        &painter,
        plot,
        &telemetry.wet_spectrum_db,
        sample_rate,
        min_hz,
        max_hz,
        min_db,
        max_db,
        WET_L_COLOR,
        1.7,
    );

    painter.text(
        Pos2::new(plot.left() + 4.0, rect.top() + 4.0),
        Align2::LEFT_TOP,
        format!("SPECTRUM  {FFT_SIZE}-pt Hann FFT"),
        FontId::monospace(10.0),
        LABEL_TITLE,
    );

    if let Some(pos) = resp.hover_pos().filter(|p| plot.contains(*p)) {
        draw_spectrum_cursor(&painter, rect, plot, pos, min_hz, max_hz, min_db, max_db);
    }
}

fn draw_spectrum_grid(
    painter: &egui::Painter,
    plot: Rect,
    min_hz: f32,
    max_hz: f32,
    min_db: f32,
    max_db: f32,
) {
    for db in [0, -12, -24, -36, -48, -60, -72, -84] {
        let y = db_to_y(db as f32, plot.top(), plot.height(), min_db, max_db);
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0_f32, if db == 0 { GRID_ZERO } else { GRID_COLOR }),
        );
        painter.text(
            Pos2::new(plot.left() - 4.0, y),
            Align2::RIGHT_CENTER,
            format!("{db}"),
            FontId::monospace(9.0),
            LABEL_DIM,
        );
    }

    for (hz, label) in [
        (20.0_f32, "20"),
        (50.0, "50"),
        (100.0, "100"),
        (200.0, "200"),
        (500.0, "500"),
        (1000.0, "1k"),
        (2000.0, "2k"),
        (5000.0, "5k"),
        (10_000.0, "10k"),
        (20_000.0, "20k"),
    ] {
        if hz > max_hz {
            continue;
        }
        let x = hz_to_x(hz, plot.left(), plot.width(), min_hz, max_hz);
        painter.line_segment(
            [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
            Stroke::new(1.0_f32, GRID_COLOR),
        );
        painter.text(
            Pos2::new(x, plot.bottom() + 4.0),
            Align2::CENTER_TOP,
            label,
            FontId::monospace(9.0),
            LABEL_DIM,
        );
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "spectrum cursor readout parameters"
)]
fn draw_spectrum_cursor(
    painter: &egui::Painter,
    rect: Rect,
    plot: Rect,
    pos: Pos2,
    min_hz: f32,
    max_hz: f32,
    min_db: f32,
    max_db: f32,
) {
    let t_x = ((pos.x - plot.left()) / plot.width()).clamp(0.0, 1.0);
    let hz = min_hz * (max_hz / min_hz).powf(t_x);
    let t_y = ((pos.y - plot.top()) / plot.height()).clamp(0.0, 1.0);
    let db = max_db - t_y * (max_db - min_db);

    painter.line_segment(
        [
            Pos2::new(pos.x, plot.top()),
            Pos2::new(pos.x, plot.bottom()),
        ],
        Stroke::new(0.8_f32, Color32::from_rgb(90, 102, 120)),
    );
    painter.line_segment(
        [
            Pos2::new(plot.left(), pos.y),
            Pos2::new(plot.right(), pos.y),
        ],
        Stroke::new(0.8_f32, Color32::from_rgb(90, 102, 120)),
    );
    let readout = if hz >= 1000.0 {
        format!("{:.2} kHz  {db:.1} dB", hz / 1000.0)
    } else {
        format!("{hz:.0} Hz  {db:.1} dB")
    };
    painter.text(
        Pos2::new(plot.right() - 4.0, rect.top() + 4.0),
        Align2::RIGHT_TOP,
        readout,
        FontId::monospace(10.0),
        Color32::from_rgb(225, 232, 242),
    );
}

#[expect(
    clippy::too_many_arguments,
    reason = "spectrum curve plotting parameters"
)]
fn paint_spectrum_curve(
    painter: &egui::Painter,
    plot: Rect,
    bins_db: &[f32],
    sample_rate: u32,
    min_hz: f32,
    max_hz: f32,
    min_db: f32,
    max_db: f32,
    color: Color32,
    stroke_w: f32,
) {
    if bins_db.len() < 2 || sample_rate == 0 {
        return;
    }
    let bin_hz = sample_rate as f32 / FFT_SIZE as f32;
    let columns = (plot.width() as usize).clamp(64, 480);
    let mut points = Vec::with_capacity(columns);

    for col in 0..columns {
        let t = col as f32 / (columns - 1) as f32;
        let hz = min_hz * (max_hz / min_hz).powf(t);
        let next_t = (col + 1).min(columns - 1) as f32 / (columns - 1) as f32;
        let next_hz = min_hz * (max_hz / min_hz).powf(next_t);

        let bin_f = hz / bin_hz;
        let bin_end = (next_hz / bin_hz).ceil() as usize;
        let bin_start = bin_f.floor() as usize;

        let db = if bin_end > bin_start + 1 && bin_start < bins_db.len() {
            let end = bin_end.min(bins_db.len() - 1);
            bins_db[bin_start..=end]
                .iter()
                .copied()
                .fold(FLOOR_DB, f32::max)
        } else {
            let b0 = bin_start.min(bins_db.len() - 1);
            let b1 = (b0 + 1).min(bins_db.len() - 1);
            let frac = (bin_f - b0 as f32).clamp(0.0, 1.0);
            bins_db[b0] + (bins_db[b1] - bins_db[b0]) * frac
        };

        let x = plot.left() + t * plot.width();
        let y = db_to_y(db, plot.top(), plot.height(), min_db, max_db);
        points.push(Pos2::new(x, y));
    }

    if points.len() >= 2 {
        painter.add(Shape::line(points, Stroke::new(stroke_w, color)));
    }
}

fn draw_time_axis(painter: &egui::Painter, plot: Rect, span_secs: f32, draw_grid: bool) {
    for div in 0..=4 {
        let frac = div as f32 / 4.0;
        let x = plot.left() + frac * plot.width();
        if draw_grid && div > 0 && div < 4 {
            painter.line_segment(
                [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
                Stroke::new(1.0_f32, GRID_COLOR),
            );
        }
        let ago = (1.0 - frac) * span_secs;
        let lbl = if ago < 0.05 {
            "now".to_string()
        } else {
            format!("-{ago:.0}s")
        };
        painter.text(
            Pos2::new(x, plot.bottom() + 3.0),
            Align2::CENTER_TOP,
            lbl,
            FontId::monospace(8.5),
            LABEL_DIM,
        );
    }
}

fn draw_gain_delta_subplot(
    painter: &egui::Painter,
    plot: Rect,
    telemetry: &TelemetryAnalyzer,
    start: usize,
    count: usize,
) {
    for db in [18, 9, 0, -9, -18] {
        let y = db_to_y(db as f32, plot.top(), plot.height(), -18.0, 18.0);
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0_f32, if db == 0 { GRID_ZERO } else { GRID_COLOR }),
        );
        if db == 18 || db == 0 || db == -18 {
            painter.text(
                Pos2::new(plot.left() - 4.0, y),
                Align2::RIGHT_CENTER,
                format!("{db:+}"),
                FontId::monospace(8.5),
                LABEL_DIM,
            );
        }
    }
    let max_pts = (plot.width() as usize / 2).clamp(64, 240);
    let buckets = phase_locked_buckets(telemetry.history_seq, count, max_pts);
    let step_x = plot.width() / (count - 1).max(1) as f32;
    let zero_y = db_to_y(0.0, plot.top(), plot.height(), -18.0, 18.0);
    let mut delta_pts = Vec::with_capacity(buckets.len());
    for (i, end) in buckets {
        let inv = 1.0 / (end - i).max(1) as f32;
        let mut delta_sum = 0.0_f32;
        for k in i..end {
            delta_sum += telemetry.history[start + k].gain_delta_db;
        }
        let delta = delta_sum * inv;
        let x_left = plot.left() + i as f32 * step_x;
        let x_right = (plot.left() + end as f32 * step_x).min(plot.right());
        let x_mid = plot.left() + ((i + end - 1) as f32 * 0.5) * step_x;
        let y = db_to_y(delta, plot.top(), plot.height(), -18.0, 18.0);
        if (y - zero_y).abs() > 0.6 {
            let color = if delta >= 0.0 {
                Color32::from_rgba_unmultiplied(72, 218, 160, 95)
            } else {
                Color32::from_rgba_unmultiplied(242, 118, 92, 110)
            };
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(x_left, y.min(zero_y)),
                    Pos2::new(x_right.max(x_left + 1.0), y.max(zero_y)),
                ),
                CornerRadius::ZERO,
                color,
            );
        }
        delta_pts.push(Pos2::new(x_mid, y));
    }
    painter.add(Shape::line(delta_pts, Stroke::new(1.5_f32, WET_L_COLOR)));
}

fn draw_stereo_width_subplot(
    painter: &egui::Painter,
    plot: Rect,
    telemetry: &TelemetryAnalyzer,
    start: usize,
    count: usize,
    show_dry: bool,
) {
    for (norm, label) in [(1.0_f32, "100%"), (0.5, "50%"), (0.0, "0%")] {
        let y = plot.bottom() - norm * plot.height();
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0_f32, if norm == 0.5 { GRID_ZERO } else { GRID_COLOR }),
        );
        painter.text(
            Pos2::new(plot.left() - 4.0, y),
            Align2::RIGHT_CENTER,
            label,
            FontId::monospace(8.5),
            LABEL_DIM,
        );
    }
    let max_pts = (plot.width() as usize / 2).clamp(64, 240);
    let buckets = phase_locked_buckets(telemetry.history_seq, count, max_pts);
    let step_x = plot.width() / (count - 1).max(1) as f32;
    let mut dry_w_pts = Vec::with_capacity(buckets.len());
    let mut wet_w_pts = Vec::with_capacity(buckets.len());
    let mut corr_pts = Vec::with_capacity(buckets.len());
    for (i, end) in buckets {
        let inv = 1.0 / (end - i).max(1) as f32;
        let (mut dw, mut ww, mut corr) = (0.0_f32, 0.0_f32, 0.0_f32);
        for k in i..end {
            let pt = telemetry.history[start + k];
            dw += pt.dry_width;
            ww += pt.wet_width;
            corr += pt.wet_corr;
        }
        let x = plot.left() + ((i + end - 1) as f32 * 0.5) * step_x;
        dry_w_pts.push(Pos2::new(x, plot.bottom() - (dw * inv) * plot.height()));
        wet_w_pts.push(Pos2::new(x, plot.bottom() - (ww * inv) * plot.height()));
        let corr_norm = ((corr * inv) * 0.5 + 0.5).clamp(0.0, 1.0);
        corr_pts.push(Pos2::new(x, plot.bottom() - corr_norm * plot.height()));
    }
    if show_dry {
        painter.add(Shape::line(dry_w_pts, Stroke::new(1.2_f32, DRY_COLOR)));
    }
    painter.add(Shape::line(wet_w_pts, Stroke::new(1.6_f32, WET_R_COLOR)));
    painter.add(Shape::line(
        corr_pts,
        Stroke::new(1.1_f32, Color32::from_rgba_unmultiplied(186, 148, 250, 185)),
    ));
}

fn draw_histogram_bars(painter: &egui::Painter, plot: Rect, hist: &LevelHistogram, show_dry: bool) {
    let max_bin = hist
        .wet_bins
        .iter()
        .chain(if show_dry {
            hist.dry_bins.iter()
        } else {
            [].iter()
        })
        .copied()
        .fold(0.0_f32, f32::max);
    if max_bin <= 1e-4 {
        painter.text(
            plot.center(),
            Align2::CENTER_CENTER,
            "Press Play to accumulate loudness distribution",
            FontId::monospace(10.0),
            LABEL_DIM,
        );
        return;
    }

    let bar_w = plot.width() / HIST_BINS as f32;
    for i in 0..HIST_BINS {
        let x0 = plot.left() + i as f32 * bar_w;
        let x1 = (x0 + bar_w - 0.8).max(x0 + 1.0);
        if show_dry && hist.dry_bins[i] > 1e-4 {
            let h = (hist.dry_bins[i] / max_bin).clamp(0.0, 1.0) * plot.height();
            let r = Rect::from_min_max(
                Pos2::new(x0, plot.bottom() - h),
                Pos2::new(x1, plot.bottom()),
            );
            painter.rect_filled(r, CornerRadius::same(1), DRY_FILL);
            painter.line_segment(
                [
                    Pos2::new(x0, plot.bottom() - h),
                    Pos2::new(x1, plot.bottom() - h),
                ],
                Stroke::new(1.2_f32, DRY_COLOR),
            );
        }
        if hist.wet_bins[i] > 1e-4 {
            let h = (hist.wet_bins[i] / max_bin).clamp(0.0, 1.0) * plot.height();
            let r = Rect::from_min_max(
                Pos2::new(x0 + 0.5, plot.bottom() - h),
                Pos2::new(x1 - 0.5, plot.bottom()),
            );
            let fill = if HIST_MIN_DB + i as f32 >= 0.0 {
                Color32::from_rgba_unmultiplied(242, 84, 92, 195)
            } else {
                WET_FILL
            };
            painter.rect_filled(r, CornerRadius::same(1), fill);
        }
    }

    if show_dry {
        if let Some(med) = LevelHistogram::median_db(&hist.dry_bins) {
            let x = plot.left()
                + ((med - HIST_MIN_DB) / HIST_BINS as f32).clamp(0.0, 1.0) * plot.width();
            painter.line_segment(
                [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
                Stroke::new(1.4_f32, DRY_COLOR),
            );
        }
    }
    if let Some(med) = LevelHistogram::median_db(&hist.wet_bins) {
        let x =
            plot.left() + ((med - HIST_MIN_DB) / HIST_BINS as f32).clamp(0.0, 1.0) * plot.width();
        painter.line_segment(
            [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
            Stroke::new(1.8_f32, WET_R_COLOR),
        );
    }
}

fn allocate_plot_canvas(ui: &mut Ui) -> (Rect, egui::Response) {
    let desired = Vec2::new(
        ui.available_width().max(140.0),
        ui.available_height().clamp(115.0, 760.0),
    );
    ui.allocate_exact_size(desired, Sense::hover())
}

fn paint_panel_bg(painter: &egui::Painter, rect: Rect) {
    painter.rect_filled(rect, CornerRadius::same(6), BG_CANVAS);
    painter.rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0_f32, GRID_COLOR),
        egui::StrokeKind::Inside,
    );
}

fn db_to_y(db: f32, top: f32, height: f32, min_db: f32, max_db: f32) -> f32 {
    let norm = ((db - min_db) / (max_db - min_db)).clamp(0.0, 1.0);
    top + (1.0 - norm) * height
}

fn db_to_x(db: f32, left: f32, width: f32, min_db: f32, max_db: f32) -> f32 {
    let norm = ((db - min_db) / (max_db - min_db)).clamp(0.0, 1.0);
    left + norm * width
}

fn hz_to_x(hz: f32, left: f32, width: f32, min_hz: f32, max_hz: f32) -> f32 {
    let norm = ((hz / min_hz).ln() / (max_hz / min_hz).ln()).clamp(0.0, 1.0);
    left + norm * width
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_locked_buckets_keep_exact_sample_membership_from_startup() {
        // Right at startup (history_seq = MAX_HISTORY_POINTS), pushing samples one by one
        // must keep every interior bucket bound to the exact same absolute sample indices.
        for &(count, max_pts) in &[(300, 190), (600, 190), (1200, 190), (600, 120)] {
            let mut prev_abs_buckets: Option<Vec<(u64, u64)>> = None;
            for step in 0..15u64 {
                let seq = crate::telemetry::MAX_HISTORY_POINTS as u64 + step;
                let abs_start = seq - count as u64;
                let buckets = phase_locked_buckets(seq, count, max_pts);
                let abs_buckets: Vec<(u64, u64)> = buckets
                    .iter()
                    .map(|&(i, end)| (abs_start + i as u64, abs_start + end as u64))
                    .collect();
                if let Some(prev) = &prev_abs_buckets {
                    // Every full interior bucket from the previous frame (excluding the
                    // leftmost exiting bucket and rightmost growing bucket) must reappear
                    // verbatim in the next frame.
                    for &(a, b) in &prev[1..prev.len().saturating_sub(1)] {
                        assert!(
                            abs_buckets.contains(&(a, b)),
                            "bucket ({a}..{b}) shifted on step {step} (count={count}, max_pts={max_pts})"
                        );
                    }
                }
                prev_abs_buckets = Some(abs_buckets);
            }
        }
    }
}
