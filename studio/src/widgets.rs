// SPDX-License-Identifier: MPL-2.0

//! Renders a `rackkit::lua::Plugin`'s presets, parameters, and `ui { }` layout into `egui`.

use egui::{
    Align2, Color32, ComboBox, CornerRadius, FontId, Frame, Pos2, Rect, RichText, Sense, Stroke,
    Ui, Vec2,
};

use crate::engine_bridge::{Kind, Param, Plugin, Taper, Widget};

/// User interaction emitted by the effect controls view.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ControlAction {
    SetParam { param: usize, value: f32 },
    ApplyPreset(usize),
    ResetDefaults,
}

/// Draws the preset strip and parameter layout for `plugin` with current `values`.
pub(crate) fn draw_plugin_controls(
    ui: &mut Ui,
    plugin: &Plugin,
    values: &[f32],
    actions: &mut Vec<ControlAction>,
) {
    draw_presets_bar(ui, plugin, values, actions);
    ui.add_space(6.0);

    if plugin.params.is_empty() {
        ui.label(
            RichText::new("This plug-in declares no parameters.")
                .weak()
                .italics(),
        );
        return;
    }

    if plugin.ui.is_empty() {
        for (index, param) in plugin.params.iter().enumerate() {
            let value = values.get(index).copied().unwrap_or(param.default);
            draw_param_row(ui, index, param, value, None, None, actions);
            ui.add_space(4.0);
        }
    } else {
        draw_widget_list(
            ui,
            &plugin.info.id,
            &plugin.ui,
            &plugin.params,
            values,
            false,
            actions,
        );
    }
}

fn draw_presets_bar(
    ui: &mut Ui,
    plugin: &Plugin,
    values: &[f32],
    actions: &mut Vec<ControlAction>,
) {
    let any_modified = plugin
        .params
        .iter()
        .enumerate()
        .any(|(i, p)| values.get(i).is_some_and(|&v| (v - p.default).abs() > 1e-4));

    ui.horizontal_wrapped(|ui| {
        if !plugin.presets.is_empty() {
            ui.label(RichText::new("Presets").strong().small().weak());
            let active = plugin.presets.iter().position(|preset| {
                preset.values.iter().all(|(idx, target)| {
                    values
                        .get(*idx)
                        .is_some_and(|cur| (cur - target).abs() < 1e-4)
                })
            });

            let inline_limit = if ui.available_width() < 420.0 { 3 } else { 6 };
            if plugin.presets.len() <= inline_limit {
                for (idx, preset) in plugin.presets.iter().enumerate() {
                    let selected = active == Some(idx);
                    if ui.selectable_label(selected, &preset.name).clicked() {
                        actions.push(ControlAction::ApplyPreset(idx));
                    }
                }
            } else {
                let current_name = active.map_or("Custom", |i| plugin.presets[i].name.as_str());
                ComboBox::from_id_salt(("preset_combo", &plugin.info.id))
                    .selected_text(current_name)
                    .show_ui(ui, |ui| {
                        for (idx, preset) in plugin.presets.iter().enumerate() {
                            if ui
                                .selectable_label(active == Some(idx), &preset.name)
                                .clicked()
                            {
                                actions.push(ControlAction::ApplyPreset(idx));
                            }
                        }
                    });
            }

            if active.is_none() {
                ui.label(
                    RichText::new("Custom")
                        .small()
                        .italics()
                        .color(Color32::from_rgb(138, 178, 170)),
                );
            }
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(2.0);
            if ui
                .add_enabled(
                    any_modified,
                    egui::Button::new(RichText::new("Reset").small()),
                )
                .on_hover_text("Snap every parameter back to its declared default value")
                .clicked()
            {
                actions.push(ControlAction::ResetDefaults);
            }
        });
    });
}

fn draw_widget_list(
    ui: &mut Ui,
    plugin_id: &str,
    widgets: &[Widget],
    params: &[Param],
    values: &[f32],
    disabled: bool,
    actions: &mut Vec<ControlAction>,
) {
    for (widget_idx, widget) in widgets.iter().enumerate() {
        match widget {
            Widget::Control { param, label, help } => {
                if let Some(spec) = params.get(*param) {
                    let value = values.get(*param).copied().unwrap_or(spec.default);
                    ui.add_enabled_ui(!disabled, |ui| {
                        draw_param_row(
                            ui,
                            *param,
                            spec,
                            value,
                            label.as_deref(),
                            help.as_deref(),
                            actions,
                        );
                    });
                    ui.add_space(4.0);
                }
            }
            Widget::Fader { param, label, help } => {
                if let Some(spec) = params.get(*param) {
                    let value = values.get(*param).copied().unwrap_or(spec.default);
                    ui.add_enabled_ui(!disabled, |ui| {
                        draw_fader(
                            ui,
                            *param,
                            spec,
                            value,
                            label.as_deref(),
                            help.as_deref(),
                            36.0,
                            actions,
                        );
                    });
                    ui.add_space(4.0);
                }
            }
            Widget::Label(text) => {
                ui.add_enabled_ui(!disabled, |ui| {
                    ui.label(RichText::new(text).small().weak().italics());
                });
                ui.add_space(4.0);
            }
            Widget::Row { items, help } => {
                draw_row(
                    ui,
                    plugin_id,
                    widget_idx,
                    items,
                    help.as_deref(),
                    params,
                    values,
                    disabled,
                    actions,
                );
                ui.add_space(6.0);
            }
            Widget::Group {
                name,
                items,
                enabled_by,
                help,
                collapsed,
            } => {
                draw_group(
                    ui,
                    plugin_id,
                    widget_idx,
                    name.as_deref(),
                    items,
                    *enabled_by,
                    help.as_deref(),
                    *collapsed,
                    params,
                    values,
                    disabled,
                    actions,
                );
                ui.add_space(6.0);
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "row layout renderer needs full widget context"
)]
fn draw_row(
    ui: &mut Ui,
    plugin_id: &str,
    row_idx: usize,
    items: &[Widget],
    help: Option<&str>,
    params: &[Param],
    values: &[f32],
    disabled: bool,
    actions: &mut Vec<ControlAction>,
) {
    if items.is_empty() {
        return;
    }

    // Pure fader row -> pro studio console fader bank with gridlines + horizontal scroll fallback.
    if items.iter().all(|w| matches!(w, Widget::Fader { .. })) {
        draw_fader_bank(
            ui, plugin_id, row_idx, items, help, params, values, disabled, actions,
        );
        return;
    }

    // Side-by-side groups (e.g. Low-Cut + High-Cut) share equal columns when wide enough,
    // and stack full-width vertically in narrow split panes.
    if items.iter().all(|w| matches!(w, Widget::Group { .. })) {
        if ui.available_width() >= 640.0 {
            ui.columns(items.len(), |cols| {
                for (col_idx, (col_ui, item)) in cols.iter_mut().zip(items).enumerate() {
                    if let Widget::Group {
                        name,
                        items: child_items,
                        enabled_by,
                        help: child_help,
                        collapsed,
                    } = item
                    {
                        draw_group(
                            col_ui,
                            plugin_id,
                            row_idx * 100 + col_idx,
                            name.as_deref(),
                            child_items,
                            *enabled_by,
                            child_help.as_deref(),
                            *collapsed,
                            params,
                            values,
                            disabled,
                            actions,
                        );
                    }
                }
            });
        } else {
            draw_widget_list(ui, plugin_id, items, params, values, disabled, actions);
        }
        return;
    }

    // General horizontal row fallback.
    let resp = ui
        .horizontal_wrapped(|ui| {
            draw_widget_list(ui, plugin_id, items, params, values, disabled, actions);
        })
        .response;
    if let Some(tip) = help {
        resp.on_hover_text(tip);
    }
}

const FADER_TRACK_HEIGHT: f32 = 128.0;
const FADER_TOP_HEIGHT: f32 = 16.0;
const FADER_BOTTOM_HEIGHT: f32 = 18.0;

#[expect(
    clippy::too_many_arguments,
    reason = "fader bank rendering needs plugin id, items, values, and action sink"
)]
fn draw_fader_bank(
    ui: &mut Ui,
    plugin_id: &str,
    row_idx: usize,
    items: &[Widget],
    help: Option<&str>,
    params: &[Param],
    values: &[f32],
    disabled: bool,
    actions: &mut Vec<ControlAction>,
) {
    let count = items.len();
    let avail = ui.available_width();
    let scale_gutter = if count >= 6 { 28.0_f32 } else { 0.0_f32 };
    let spacing_total =
        (count.saturating_sub(1) as f32) * 2.0 + if scale_gutter > 0.0 { 4.0 } else { 0.0 };
    let inner_avail = (avail - scale_gutter - spacing_total - 20.0).max(0.0);
    let min_col_w = if avail < 520.0 { 36.0_f32 } else { 28.0_f32 };
    let col_w = (inner_avail / count.max(1) as f32).clamp(min_col_w, 54.0_f32);
    let total_strip_w = scale_gutter + (count as f32) * col_w + spacing_total;
    let overflows = total_strip_w > (avail - 16.0).max(0.0);
    let bank_frame = Frame::new()
        .fill(if disabled {
            Color32::from_rgb(20, 22, 26)
        } else {
            Color32::from_rgb(22, 25, 31)
        })
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(48, 54, 66)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(8, 8));

    let _ = help;
    bank_frame.show(ui, |ui| {
        let mut scroll = egui::ScrollArea::horizontal()
            .id_salt(("fader_bank", plugin_id, row_idx, count))
            .auto_shrink([false, true]);
        if overflows {
            scroll =
                scroll.scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible);
        }
        scroll.show(ui, |ui| {
            ui.add_enabled_ui(!disabled, |ui| {
                draw_fader_strip(ui, items, params, values, scale_gutter, col_w, actions);
            });
            if overflows {
                // Reserve clean vertical room below band labels for the always-visible scrollbar.
                ui.add_space(12.0);
            }
        });
    });
}

fn draw_fader_strip(
    ui: &mut Ui,
    items: &[Widget],
    params: &[Param],
    values: &[f32],
    scale_gutter: f32,
    col_w: f32,
    actions: &mut Vec<ControlAction>,
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        if scale_gutter > 0.0 {
            if let Some(spec) = items.first().and_then(|w| match w {
                Widget::Fader { param, .. } => params.get(*param),
                _ => None,
            }) {
                draw_fader_scale(ui, spec, scale_gutter);
            }
        }
        for item in items {
            let Widget::Fader { param, label, help } = item else {
                continue;
            };
            let Some(spec) = params.get(*param) else {
                continue;
            };
            let value = values.get(*param).copied().unwrap_or(spec.default);
            draw_fader(
                ui,
                *param,
                spec,
                value,
                label.as_deref(),
                help.as_deref(),
                col_w,
                actions,
            );
        }
    });
}

fn fader_value_to_norm(param: &Param, v: f32) -> f32 {
    let clamped = v.clamp(param.min, param.max);
    if param.taper == Taper::Log && param.min > 0.0 && param.max > param.min {
        ((clamped / param.min).ln() / (param.max / param.min).ln()).clamp(0.0, 1.0)
    } else if (param.max - param.min).abs() > 1e-9 {
        ((clamped - param.min) / (param.max - param.min)).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn fader_norm_to_value(param: &Param, n: f32) -> f32 {
    let n = n.clamp(0.0, 1.0);
    if param.taper == Taper::Log && param.min > 0.0 && param.max > param.min {
        param.min * (param.max / param.min).powf(n)
    } else {
        param.min + (param.max - param.min) * n
    }
}

fn draw_fader_scale(ui: &mut Ui, spec: &Param, width: f32) {
    let total_h = FADER_TOP_HEIGHT + FADER_TRACK_HEIGHT + FADER_BOTTOM_HEIGHT;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, total_h), Sense::hover());
    let painter = ui.painter();
    let track_top = rect.top() + FADER_TOP_HEIGHT + 6.0;
    let track_bottom = rect.top() + FADER_TOP_HEIGHT + FADER_TRACK_HEIGHT - 6.0;
    let color = Color32::from_rgb(108, 118, 134);
    let font = FontId::monospace(9.0);

    let ticks: &[(f32, String)] = if spec.min < 0.0 && spec.max > 0.0 {
        &[
            (1.0, format!("{:+.0}", spec.max)),
            (0.75, format!("{:+.0}", spec.max * 0.5)),
            (0.5, "0".to_string()),
            (0.25, format!("{:+.0}", spec.min * 0.5)),
            (0.0, format!("{:+.0}", spec.min)),
        ]
    } else {
        &[
            (1.0, format!("{:.0}", spec.max)),
            (0.5, format!("{:.0}", f32::midpoint(spec.min, spec.max))),
            (0.0, format!("{:.0}", spec.min)),
        ]
    };

    for (norm, text) in ticks {
        let y = egui::lerp(track_bottom..=track_top, *norm);
        painter.text(
            Pos2::new(rect.right() - 4.0, y),
            Align2::RIGHT_CENTER,
            text,
            font.clone(),
            color,
        );
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "vertical fader rendering needs param spec, value, geometry, and action sink"
)]
fn draw_fader(
    ui: &mut Ui,
    index: usize,
    param: &Param,
    value: f32,
    label_override: Option<&str>,
    help_override: Option<&str>,
    width: f32,
    actions: &mut Vec<ControlAction>,
) {
    let label = label_override.unwrap_or(&param.name);
    let help = help_override.unwrap_or(&param.help);
    let tooltip = format_param_tooltip(param, help);
    let modified = (value - param.default).abs() > 1e-4;
    let total_h = FADER_TOP_HEIGHT + FADER_TRACK_HEIGHT + FADER_BOTTOM_HEIGHT;

    let (rect, _col_resp) = ui.allocate_exact_size(Vec2::new(width, total_h), Sense::hover());
    let track_interact_rect = Rect::from_min_max(
        Pos2::new(rect.left(), rect.top() + FADER_TOP_HEIGHT),
        Pos2::new(
            rect.right(),
            rect.top() + FADER_TOP_HEIGHT + FADER_TRACK_HEIGHT,
        ),
    );
    let resp = ui.interact(
        track_interact_rect,
        ui.make_persistent_id(("fader_track", &param.id, index)),
        Sense::click_and_drag(),
    );
    let track_top = rect.top() + FADER_TOP_HEIGHT + 6.0;
    let track_bottom = rect.top() + FADER_TOP_HEIGHT + FADER_TRACK_HEIGHT - 6.0;
    let track_h = (track_bottom - track_top).max(1.0);

    if resp.double_clicked() {
        actions.push(ControlAction::SetParam {
            param: index,
            value: param.default,
        });
    } else if resp.dragged() {
        let fine = ui.input(|i| i.modifiers.shift);
        if fine {
            let cur_norm = fader_value_to_norm(param, value);
            let delta_norm = -resp.drag_delta().y / track_h * 0.2;
            let next = fader_norm_to_value(param, cur_norm + delta_norm);
            actions.push(ControlAction::SetParam {
                param: index,
                value: next,
            });
        } else if let Some(pos) = resp.interact_pointer_pos() {
            let norm = ((track_bottom - pos.y) / track_h).clamp(0.0, 1.0);
            let mut next = fader_norm_to_value(param, norm);
            if param.min < 0.0 && param.max > 0.0 && next.abs() < (param.max - param.min) * 0.012 {
                next = 0.0;
            }
            actions.push(ControlAction::SetParam {
                param: index,
                value: next,
            });
        }
    } else if resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            if pos.y >= rect.top() + FADER_TOP_HEIGHT
                && pos.y <= rect.top() + FADER_TOP_HEIGHT + FADER_TRACK_HEIGHT
            {
                let norm = ((track_bottom - pos.y) / track_h).clamp(0.0, 1.0);
                actions.push(ControlAction::SetParam {
                    param: index,
                    value: fader_norm_to_value(param, norm),
                });
            }
        }
    } else if resp.hovered() {
        let scroll_y = ui.input(|i| i.raw_scroll_delta.y);
        if scroll_y.abs() > 0.1 {
            let step = if ui.input(|i| i.modifiers.shift) {
                0.005
            } else {
                0.025
            };
            let next = fader_norm_to_value(
                param,
                fader_value_to_norm(param, value) + scroll_y.signum() * step,
            );
            actions.push(ControlAction::SetParam {
                param: index,
                value: next,
            });
        }
    }

    paint_fader(
        ui,
        rect,
        track_top,
        track_bottom,
        param,
        value,
        label,
        modified,
        resp.hovered() || resp.dragged(),
    );

    resp.on_hover_text(format!(
        "{}\n\n{}\nDrag vertically (Shift = fine) · Double-click to reset",
        param.readout(value),
        tooltip
    ));
}

#[expect(
    clippy::too_many_arguments,
    reason = "fader painter receives precomputed geometry and visual flags"
)]
fn paint_fader(
    ui: &Ui,
    rect: Rect,
    track_top: f32,
    track_bottom: f32,
    param: &Param,
    value: f32,
    label: &str,
    modified: bool,
    active: bool,
) {
    let painter = ui.painter();
    let cx = rect.center().x;

    // Subtle horizontal grid ticks across each column (top, +50%, 0, -50%, bottom).
    let bipolar = param.min < 0.0 && param.max > 0.0;
    let tick_norms: &[f32] = if bipolar {
        &[0.0, 0.25, 0.5, 0.75, 1.0]
    } else {
        &[0.0, 0.5, 1.0]
    };
    for &tn in tick_norms {
        let ty = egui::lerp(track_bottom..=track_top, tn);
        let is_zero = bipolar && (tn - 0.5).abs() < 1e-3;
        painter.line_segment(
            [Pos2::new(rect.left(), ty), Pos2::new(rect.right(), ty)],
            Stroke::new(
                if is_zero { 1.0_f32 } else { 0.5_f32 },
                if is_zero {
                    Color32::from_rgb(76, 86, 102)
                } else {
                    Color32::from_rgb(38, 42, 52)
                },
            ),
        );
    }

    // Recessed fader slot.
    let slot_rect = Rect::from_min_max(
        Pos2::new(cx - 2.5, track_top),
        Pos2::new(cx + 2.5, track_bottom),
    );
    painter.rect_filled(slot_rect, 2.0, Color32::from_rgb(13, 15, 19));
    painter.rect_stroke(
        slot_rect,
        2.0,
        Stroke::new(0.75_f32, Color32::from_rgb(48, 54, 64)),
        egui::StrokeKind::Inside,
    );

    // Value fill bar (from 0 dB center for bipolar, or from bottom for unipolar).
    let val_norm = fader_value_to_norm(param, value);
    let val_y = egui::lerp(track_bottom..=track_top, val_norm);
    let origin_y = if bipolar {
        egui::lerp(track_bottom..=track_top, fader_value_to_norm(param, 0.0))
    } else {
        track_bottom
    };
    let fill_top = val_y.min(origin_y);
    let fill_bot = val_y.max(origin_y);
    if fill_bot - fill_top > 0.5 {
        let fill_color = if bipolar && value < -1e-4 {
            Color32::from_rgb(76, 168, 214)
        } else {
            Color32::from_rgb(56, 206, 162)
        };
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(cx - 2.0, fill_top), Pos2::new(cx + 2.0, fill_bot)),
            1.5,
            fill_color,
        );
    }

    // Hardware fader cap.
    let cap_w = (rect.width() - 8.0).clamp(16.0, 24.0);
    let cap_rect = Rect::from_center_size(Pos2::new(cx, val_y), Vec2::new(cap_w, 10.0));
    let cap_fill = if active {
        Color32::from_rgb(72, 82, 98)
    } else if modified {
        Color32::from_rgb(54, 64, 78)
    } else {
        Color32::from_rgb(44, 50, 60)
    };
    let cap_stroke = if active {
        Color32::from_rgb(142, 232, 202)
    } else if modified {
        Color32::from_rgb(84, 198, 164)
    } else {
        Color32::from_rgb(90, 98, 114)
    };
    painter.rect_filled(cap_rect, 2.5, cap_fill);
    painter.rect_stroke(
        cap_rect,
        2.5,
        Stroke::new(1.0_f32, cap_stroke),
        egui::StrokeKind::Inside,
    );
    painter.line_segment(
        [
            Pos2::new(cap_rect.left() + 3.0, val_y),
            Pos2::new(cap_rect.right() - 3.0, val_y),
        ],
        Stroke::new(1.2_f32, cap_stroke),
    );

    // Compact numeric readout at top (omit unit suffix so 24 columns stay crisp).
    let top_text = if param.unit == "db" {
        if value.abs() < 0.05 {
            "0.0".to_string()
        } else {
            format!("{value:+.1}")
        }
    } else {
        param.readout(value)
    };
    painter.text(
        Pos2::new(cx, rect.top() + FADER_TOP_HEIGHT * 0.5),
        Align2::CENTER_CENTER,
        top_text,
        FontId::monospace(9.5),
        if modified {
            Color32::from_rgb(168, 232, 212)
        } else {
            Color32::from_rgb(112, 120, 134)
        },
    );

    // Frequency / band label at bottom.
    painter.text(
        Pos2::new(cx, rect.bottom() - FADER_BOTTOM_HEIGHT * 0.5),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(10.0),
        if active || modified {
            Color32::from_rgb(218, 228, 238)
        } else {
            Color32::from_rgb(148, 156, 170)
        },
    );
}

fn paint_chevron(ui: &Ui, rect: Rect, open: bool, color: Color32) {
    let c = rect.center();
    let r = 3.5_f32;
    let pts = if open {
        vec![
            Pos2::new(c.x - r, c.y - r * 0.55),
            Pos2::new(c.x + r, c.y - r * 0.55),
            Pos2::new(c.x, c.y + r * 0.75),
        ]
    } else {
        vec![
            Pos2::new(c.x - r * 0.55, c.y - r),
            Pos2::new(c.x + r * 0.75, c.y),
            Pos2::new(c.x - r * 0.55, c.y + r),
        ]
    };
    ui.painter()
        .add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

#[expect(
    clippy::too_many_arguments,
    reason = "group rendering needs layout context"
)]
fn draw_group(
    ui: &mut Ui,
    plugin_id: &str,
    group_idx: usize,
    name: Option<&str>,
    items: &[Widget],
    enabled_by: Option<usize>,
    help: Option<&str>,
    default_collapsed: bool,
    params: &[Param],
    values: &[f32],
    parent_disabled: bool,
    actions: &mut Vec<ControlAction>,
) {
    let mut group_on = true;
    let toggle_spec = enabled_by.and_then(|idx| params.get(idx).map(|p| (idx, p)));
    if let Some((idx, spec)) = toggle_spec {
        let cur = values.get(idx).copied().unwrap_or(spec.default);
        group_on = cur >= 0.5;
    }
    let inner_disabled = parent_disabled || !group_on;

    let frame = Frame::new()
        .fill(if inner_disabled {
            Color32::from_rgb(24, 26, 30)
        } else {
            Color32::from_rgb(30, 33, 39)
        })
        .stroke(Stroke::new(
            1.0_f32,
            if inner_disabled {
                Color32::from_rgb(48, 52, 60)
            } else {
                Color32::from_rgb(64, 70, 82)
            },
        ))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(10));

    let collapsible = name.is_some() || toggle_spec.is_some();
    let header_id = ui.make_persistent_id(("ui_group", plugin_id, name, group_idx));
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
        ui.ctx(),
        header_id,
        !default_collapsed,
    );

    frame.show(ui, |ui| {
        if collapsible {
            ui.horizontal(|ui| {
                let (chev_rect, chev_resp) =
                    ui.allocate_exact_size(Vec2::new(14.0, 16.0), Sense::click());
                paint_chevron(
                    ui,
                    chev_rect,
                    state.is_open(),
                    if chev_resp.hovered() {
                        Color32::from_rgb(208, 220, 234)
                    } else {
                        Color32::from_rgb(138, 148, 166)
                    },
                );
                if chev_resp.clicked() {
                    state.toggle(ui);
                }

                if let Some((idx, spec)) = toggle_spec {
                    let mut checked = group_on;
                    let resp = ui
                        .add_enabled(!parent_disabled, egui::Checkbox::without_text(&mut checked));
                    if resp.changed() {
                        actions.push(ControlAction::SetParam {
                            param: idx,
                            value: f32::from(u8::from(checked)),
                        });
                        if checked && !state.is_open() {
                            state.set_open(true);
                        }
                    }
                    let title = name.unwrap_or(&spec.name);
                    let lbl = ui
                        .add(egui::Label::new(RichText::new(title).strong()).sense(Sense::click()));
                    if lbl.clicked() {
                        state.toggle(ui);
                    }
                    if let Some(tip) =
                        help.or((!spec.help.is_empty()).then_some(spec.help.as_str()))
                    {
                        lbl.on_hover_text(tip);
                    }
                } else if let Some(title) = name {
                    let lbl = ui
                        .add(egui::Label::new(RichText::new(title).strong()).sense(Sense::click()));
                    if lbl.clicked() {
                        state.toggle(ui);
                    }
                    if let Some(tip) = help {
                        lbl.on_hover_text(tip);
                    }
                }
            });
            if state.is_open() {
                ui.add_space(4.0);
                draw_widget_list(
                    ui,
                    plugin_id,
                    items,
                    params,
                    values,
                    inner_disabled,
                    actions,
                );
            }
        } else {
            draw_widget_list(
                ui,
                plugin_id,
                items,
                params,
                values,
                inner_disabled,
                actions,
            );
        }
    });
    state.store(ui.ctx());
}

fn draw_param_row(
    ui: &mut Ui,
    index: usize,
    param: &Param,
    value: f32,
    label_override: Option<&str>,
    help_override: Option<&str>,
    actions: &mut Vec<ControlAction>,
) {
    let label = label_override.unwrap_or(&param.name);
    let help = help_override.unwrap_or(&param.help);
    let tooltip = format_param_tooltip(param, help);
    let modified = (value - param.default).abs() > 1e-4;

    let label_text = if modified {
        RichText::new(label).color(Color32::from_rgb(168, 232, 212))
    } else {
        RichText::new(label)
    };

    // On narrow mobile/compact panes, stack label+readout above a full-width slider or wrapped
    // choices so thumbs have generous travel and labels/options never clip.
    if ui.available_width() < 400.0 {
        draw_param_row_stacked(ui, index, param, value, label_text, &tooltip, actions);
        return;
    }

    ui.horizontal(|ui| {
        let label_w = (ui.available_width() * 0.28).clamp(76.0, 116.0);
        let lbl = ui
            .add_sized([label_w, 20.0], egui::Label::new(label_text).truncate())
            .on_hover_text(&tooltip);

        match &param.kind {
            Kind::Number => {
                let mut current = value;
                let readout_w = 68.0_f32;
                let slider_width = (ui.available_width() - readout_w - 14.0).max(56.0);
                ui.spacing_mut().slider_width = slider_width;
                let resp = ui
                    .add(
                        egui::Slider::new(&mut current, param.min..=param.max)
                            .logarithmic(param.taper == Taper::Log)
                            .show_value(false)
                            .clamping(egui::SliderClamping::Always),
                    )
                    .on_hover_text(&tooltip);
                if resp.double_clicked() || lbl.double_clicked() {
                    actions.push(ControlAction::SetParam {
                        param: index,
                        value: param.default,
                    });
                } else if resp.changed() {
                    actions.push(ControlAction::SetParam {
                        param: index,
                        value: current,
                    });
                }
                let readout = param.readout(value);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_sized(
                        [readout_w, 20.0],
                        egui::Label::new(RichText::new(readout).monospace().small()),
                    )
                    .on_hover_text(format!(
                        "Raw value: {value:.4}\nDouble-click slider to reset"
                    ));
                });
            }
            Kind::Toggle => {
                let mut on = value >= 0.5;
                let resp = ui
                    .checkbox(&mut on, param.readout(value))
                    .on_hover_text(&tooltip);
                if resp.changed() {
                    actions.push(ControlAction::SetParam {
                        param: index,
                        value: f32::from(u8::from(on)),
                    });
                }
            }
            Kind::Choice(options) => {
                if options.len() <= 4 {
                    ui.horizontal_wrapped(|ui| {
                        for (opt_name, opt_val) in options {
                            let selected = (value - opt_val).abs() < 1e-4;
                            if ui
                                .selectable_label(selected, opt_name)
                                .on_hover_text(&tooltip)
                                .clicked()
                            {
                                actions.push(ControlAction::SetParam {
                                    param: index,
                                    value: *opt_val,
                                });
                            }
                        }
                    });
                } else {
                    let current_text = param.readout(value);
                    ComboBox::from_id_salt(("param_choice", &param.id, index))
                        .selected_text(current_text)
                        .show_ui(ui, |ui| {
                            for (opt_name, opt_val) in options {
                                let selected = (value - opt_val).abs() < 1e-4;
                                if ui.selectable_label(selected, opt_name).clicked() {
                                    actions.push(ControlAction::SetParam {
                                        param: index,
                                        value: *opt_val,
                                    });
                                }
                            }
                        });
                }
            }
        }
    });
}

fn draw_param_row_stacked(
    ui: &mut Ui,
    index: usize,
    param: &Param,
    value: f32,
    label_text: RichText,
    tooltip: &str,
    actions: &mut Vec<ControlAction>,
) {
    match &param.kind {
        Kind::Number => {
            let mut reset = false;
            ui.horizontal(|ui| {
                let lbl = ui
                    .add(egui::Label::new(label_text).truncate())
                    .on_hover_text(tooltip);
                if lbl.double_clicked() {
                    reset = true;
                }
                let readout = param.readout(value);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let r = ui
                        .label(RichText::new(readout).monospace().small())
                        .on_hover_text(format!(
                            "Raw value: {value:.4}\nDouble-tap slider to reset"
                        ));
                    if r.double_clicked() {
                        reset = true;
                    }
                });
            });
            let mut current = value;
            let slider_w = (ui.available_width() - 4.0).max(80.0);
            ui.spacing_mut().slider_width = slider_w;
            ui.spacing_mut().interact_size.y = 26.0;
            let resp = ui
                .add(
                    egui::Slider::new(&mut current, param.min..=param.max)
                        .logarithmic(param.taper == Taper::Log)
                        .show_value(false)
                        .clamping(egui::SliderClamping::Always),
                )
                .on_hover_text(tooltip);
            if reset || resp.double_clicked() {
                actions.push(ControlAction::SetParam {
                    param: index,
                    value: param.default,
                });
            } else if resp.changed() {
                actions.push(ControlAction::SetParam {
                    param: index,
                    value: current,
                });
            }
        }
        Kind::Toggle => {
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(label_text).truncate())
                    .on_hover_text(tooltip);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut on = value >= 0.5;
                    let resp = ui
                        .checkbox(&mut on, param.readout(value))
                        .on_hover_text(tooltip);
                    if resp.changed() {
                        actions.push(ControlAction::SetParam {
                            param: index,
                            value: f32::from(u8::from(on)),
                        });
                    }
                });
            });
        }
        Kind::Choice(options) => {
            ui.add(egui::Label::new(label_text).truncate())
                .on_hover_text(tooltip);
            if options.len() <= 4 {
                ui.horizontal_wrapped(|ui| {
                    for (opt_name, opt_val) in options {
                        let selected = (value - opt_val).abs() < 1e-4;
                        if ui
                            .selectable_label(selected, opt_name)
                            .on_hover_text(tooltip)
                            .clicked()
                        {
                            actions.push(ControlAction::SetParam {
                                param: index,
                                value: *opt_val,
                            });
                        }
                    }
                });
            } else {
                let current_text = param.readout(value);
                ComboBox::from_id_salt(("param_choice", &param.id, index))
                    .width((ui.available_width() - 8.0).max(120.0))
                    .selected_text(current_text)
                    .show_ui(ui, |ui| {
                        for (opt_name, opt_val) in options {
                            let selected = (value - opt_val).abs() < 1e-4;
                            if ui.selectable_label(selected, opt_name).clicked() {
                                actions.push(ControlAction::SetParam {
                                    param: index,
                                    value: *opt_val,
                                });
                            }
                        }
                    });
            }
        }
    }
}

fn format_param_tooltip(param: &Param, help: &str) -> String {
    let mut lines = Vec::new();
    if !help.is_empty() {
        lines.push(help.to_string());
    }
    let meta = match &param.kind {
        Kind::Number => {
            let taper = if param.taper == Taper::Log {
                "  |  taper: log"
            } else {
                ""
            };
            format!(
                "id: {}  |  range: {}..={}  |  default: {}  |  smooth: {:.0} ms{taper}",
                param.id, param.min, param.max, param.default, param.smooth_ms
            )
        }
        Kind::Toggle => format!(
            "id: {}  |  toggle  |  default: {}  |  smooth: {:.0} ms",
            param.id,
            if param.default >= 0.5 { "on" } else { "off" },
            param.smooth_ms
        ),
        Kind::Choice(opts) => format!("id: {}  |  choice ({} options)", param.id, opts.len()),
    };
    lines.push(meta);
    lines.join("\n\n")
}
