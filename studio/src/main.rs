// SPDX-License-Identifier: MPL-2.0

//! Desktop binary entry point for `rackkit-studio`.

#![forbid(unsafe_code)]
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result<()> {
    use std::path::{Path, PathBuf};

    use rackkit_studio::{configure_theme, format_lua, StudioApp};

    fn format_one_file(path: &Path) {
        let Ok(src) = std::fs::read_to_string(path) else {
            return;
        };
        let formatted = format_lua(&src);
        if formatted != src {
            if let Err(err) = std::fs::write(path, formatted) {
                eprintln!("failed to format {}: {err}", path.display());
            } else {
                eprintln!("formatted {}", path.display());
            }
        }
    }

    fn format_paths(paths: &[PathBuf]) {
        for path in paths {
            if path.is_dir() {
                let mut files: Vec<PathBuf> = std::fs::read_dir(path)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lua"))
                    })
                    .collect();
                files.sort();
                for file in files {
                    format_one_file(&file);
                }
            } else if path.is_file() {
                format_one_file(path);
            }
        }
    }

    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if args.first().is_some_and(|a| a == "--format") {
        let paths: Vec<PathBuf> = args.into_iter().skip(1).map(PathBuf::from).collect();
        format_paths(&paths);
        return Ok(());
    }
    let cli_paths: Vec<PathBuf> = args.into_iter().map(PathBuf::from).collect();

    #[cfg(target_os = "windows")]
    let using_software_gpu = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    #[cfg(target_os = "windows")]
    let wgpu_options = {
        use std::sync::atomic::Ordering;
        use std::sync::Arc;

        use eframe::egui_wgpu::{wgpu, WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};

        let sw_flag = Arc::clone(&using_software_gpu);
        let mut setup = WgpuSetupCreateNew::default();
        setup.instance_descriptor.backends = wgpu::Backends::DX12 | wgpu::Backends::VULKAN;
        setup.native_adapter_selector = Some(Arc::new(move |adapters, surface| {
            let compatible = |a: &&wgpu::Adapter| surface.is_none_or(|s| a.is_surface_supported(s));
            let priority = |a: &wgpu::Adapter| -> u8 {
                match a.get_info().device_type {
                    wgpu::DeviceType::DiscreteGpu => 4,
                    wgpu::DeviceType::IntegratedGpu => 3,
                    wgpu::DeviceType::VirtualGpu => 2,
                    wgpu::DeviceType::Other => 1,
                    wgpu::DeviceType::Cpu => 0, // Microsoft WARP DX12 fallback (e.g. VMs)
                }
            };
            let chosen = adapters
                .iter()
                .filter(compatible)
                .max_by_key(|a| priority(a))
                .cloned()
                .ok_or_else(|| "no compatible DX12 or Vulkan adapter found".to_string())?;
            sw_flag.store(
                matches!(
                    chosen.get_info().device_type,
                    wgpu::DeviceType::Cpu | wgpu::DeviceType::VirtualGpu
                ),
                Ordering::Relaxed,
            );
            Ok(chosen)
        }));
        WgpuConfiguration {
            wgpu_setup: WgpuSetup::CreateNew(setup),
            ..Default::default()
        }
    };

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("rackkit-studio")
        .with_inner_size([1240.0, 740.0])
        .with_min_inner_size([920.0, 620.0])
        .with_drag_and_drop(true);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../../assets/icon-64.png"))
    {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        #[cfg(target_os = "windows")]
        wgpu_options,
        ..Default::default()
    };

    eframe::run_native(
        "rackkit-studio",
        options,
        Box::new(move |cc| {
            configure_theme(&cc.egui_ctx);
            #[allow(unused_mut)]
            let mut app = StudioApp::new(&cli_paths, cc.storage);
            #[cfg(target_os = "windows")]
            if using_software_gpu.load(std::sync::atomic::Ordering::Relaxed) {
                app.set_software_gl(true);
            }
            Ok(Box::new(app))
        }),
    )
}

#[cfg(target_arch = "wasm32")]
fn main() {}
