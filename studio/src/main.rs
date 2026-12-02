// SPDX-License-Identifier: MPL-2.0

//! Desktop binary entry point for `rackkit-studio`.

#![forbid(unsafe_code)]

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

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("rackkit-studio")
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([920.0, 620.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };

    eframe::run_native(
        "rackkit-studio",
        options,
        Box::new(move |cc| {
            configure_theme(&cc.egui_ctx);
            Ok(Box::new(StudioApp::new(&cli_paths, cc.storage)))
        }),
    )
}

#[cfg(target_arch = "wasm32")]
fn main() {}
