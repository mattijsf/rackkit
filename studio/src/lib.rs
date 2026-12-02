// SPDX-License-Identifier: MPL-2.0

//! `rackkit-studio`: interactive workbench for authoring, verifying, and auditioning Lua DSP effects.

#![cfg_attr(not(target_arch = "wasm32"), forbid(unsafe_code))]

mod app;
mod audio;
mod editor;
mod engine_bridge;
mod live_view;
mod loader;
mod lua_api;
mod lua_fmt;
mod music;
mod sources;
mod state;
mod telemetry;
mod tracks;
mod visuals;
mod widgets;

use egui::{Color32, CornerRadius, Visuals};

pub use crate::app::StudioApp;
pub use crate::lua_fmt::format_lua;

/// Applies the dark studio theme to an `egui::Context`.
pub fn configure_theme(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.window_fill = Color32::from_rgb(23, 26, 33);
    visuals.panel_fill = Color32::from_rgb(21, 24, 30);
    visuals.extreme_bg_color = Color32::from_rgb(15, 17, 22);
    visuals.faint_bg_color = Color32::from_rgb(26, 30, 38);
    visuals.selection.bg_fill = Color32::from_rgb(36, 102, 88);
    visuals.selection.stroke = egui::Stroke::new(1.0_f32, Color32::from_rgb(92, 224, 184));

    visuals.widgets.noninteractive.bg_stroke =
        egui::Stroke::new(1.0_f32, Color32::from_rgb(42, 48, 58));
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(32, 37, 46);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(29, 34, 42);
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, Color32::from_rgb(48, 55, 68));
    visuals.widgets.inactive.corner_radius = CornerRadius::same(4);

    visuals.widgets.hovered.bg_fill = Color32::from_rgb(40, 48, 60);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(36, 44, 56);
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, Color32::from_rgb(76, 172, 150));
    visuals.widgets.hovered.corner_radius = CornerRadius::same(4);

    visuals.widgets.active.bg_fill = Color32::from_rgb(32, 74, 68);
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0_f32, Color32::from_rgb(96, 232, 190));
    visuals.widgets.active.corner_radius = CornerRadius::same(4);

    ctx.set_theme(egui::Theme::Dark);
    ctx.options_mut(|o| o.theme_preference = egui::ThemePreference::Dark);
    ctx.set_visuals_of(egui::Theme::Dark, visuals.clone());
    ctx.set_visuals_of(egui::Theme::Light, visuals);
    ctx.style_mut(|style| {
        style.spacing.button_padding = egui::vec2(7.0, 3.0);
        style.spacing.item_spacing = egui::vec2(7.0, 5.0);
    });
}

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

/// Mounts `rackkit-studio` onto the HTML `<canvas>` element with id `canvas_id`.
///
/// # Errors
/// Returns a JS error if the canvas element is missing or WebGL2 initialization fails.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub async fn start_rackkit_studio(canvas_id: String) -> Result<(), JsValue> {
    use wasm_bindgen::JsCast as _;

    std::panic::set_hook(Box::new(|info| {
        web_sys::console::error_1(&JsValue::from_str(&format!("rackkit-studio panic: {info}")));
    }));

    let document = web_sys::window()
        .ok_or_else(|| JsValue::from_str("no browser window"))?
        .document()
        .ok_or_else(|| JsValue::from_str("no document"))?;

    let canvas = document
        .get_element_by_id(&canvas_id)
        .ok_or_else(|| JsValue::from_str(&format!("canvas #{canvas_id} not found")))?
        .dyn_into::<web_sys::HtmlCanvasElement>()
        .map_err(|_| JsValue::from_str(&format!("element #{canvas_id} is not a canvas")))?;

    let web_options = eframe::WebOptions::default();
    eframe::WebRunner::new()
        .start(
            canvas,
            web_options,
            Box::new(|cc| {
                configure_theme(&cc.egui_ctx);
                Ok(Box::new(crate::app::StudioApp::new(&[], cc.storage)))
            }),
        )
        .await
}
