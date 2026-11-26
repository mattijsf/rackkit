// SPDX-License-Identifier: MPL-2.0

//! Renders a `rackkit::lua::Plugin`'s presets, parameters, and `ui { }` layout into `egui`.

use egui::{Color32, ComboBox, CornerRadius, Frame, RichText, Stroke, Ui};

use crate::engine_bridge::{Kind, Param, Plugin, Widget};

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
        draw_widget_list(ui, &plugin.ui, &plugin.params, values, false, actions);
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

            if plugin.presets.len() <= 6 {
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
    widgets: &[Widget],
    params: &[Param],
    values: &[f32],
    disabled: bool,
    actions: &mut Vec<ControlAction>,
) {
    for widget in widgets {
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
            Widget::Label(text) => {
                ui.add_enabled_ui(!disabled, |ui| {
                    ui.label(RichText::new(text).small().weak().italics());
                });
                ui.add_space(4.0);
            }
            Widget::Group {
                name,
                items,
                enabled_by,
                help,
            } => {
                draw_group(
                    ui,
                    name.as_deref(),
                    items,
                    *enabled_by,
                    help.as_deref(),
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
    reason = "group rendering needs layout context"
)]
fn draw_group(
    ui: &mut Ui,
    name: Option<&str>,
    items: &[Widget],
    enabled_by: Option<usize>,
    help: Option<&str>,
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

    frame.show(ui, |ui| {
        if name.is_some() || toggle_spec.is_some() {
            ui.horizontal(|ui| {
                if let Some((idx, spec)) = toggle_spec {
                    let mut checked = group_on;
                    let resp = ui
                        .add_enabled(!parent_disabled, egui::Checkbox::without_text(&mut checked));
                    if resp.changed() {
                        actions.push(ControlAction::SetParam {
                            param: idx,
                            value: f32::from(u8::from(checked)),
                        });
                    }
                    let title = name.unwrap_or(&spec.name);
                    let lbl = ui.label(RichText::new(title).strong());
                    if let Some(tip) =
                        help.or((!spec.help.is_empty()).then_some(spec.help.as_str()))
                    {
                        lbl.on_hover_text(tip);
                    }
                } else if let Some(title) = name {
                    let lbl = ui.label(RichText::new(title).strong());
                    if let Some(tip) = help {
                        lbl.on_hover_text(tip);
                    }
                }
            });
            ui.add_space(4.0);
        }

        draw_widget_list(ui, items, params, values, inner_disabled, actions);
    });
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

    ui.horizontal(|ui| {
        let label_text = if modified {
            RichText::new(label).color(Color32::from_rgb(168, 232, 212))
        } else {
            RichText::new(label)
        };
        let lbl = ui
            .add_sized([116.0, 20.0], egui::Label::new(label_text).truncate())
            .on_hover_text(&tooltip);

        match &param.kind {
            Kind::Number => {
                let mut current = value;
                let slider_width = (ui.available_width() - 88.0).max(90.0);
                ui.spacing_mut().slider_width = slider_width;
                let resp = ui
                    .add(
                        egui::Slider::new(&mut current, param.min..=param.max)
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
                        [76.0, 20.0],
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

fn format_param_tooltip(param: &Param, help: &str) -> String {
    let mut lines = Vec::new();
    if !help.is_empty() {
        lines.push(help.to_string());
    }
    let meta = match &param.kind {
        Kind::Number => format!(
            "id: {}  |  range: {}..={}  |  default: {}  |  smooth: {:.0} ms",
            param.id, param.min, param.max, param.default, param.smooth_ms
        ),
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
