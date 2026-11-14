// SPDX-License-Identifier: MPL-2.0

//! Cross-platform real-time audio DSP graph engine and effects rack scripted in sandboxed Lua.
//!
//! - [`graph`] is the engine: a graph of built-in primitives, checked, compiled to a flat
//!   program, and run block-by-block over interleaved `f32` samples. It needs nothing but the
//!   standard library and builds for every platform, including WebAssembly and Android.
//! - With the `lua` feature (enabled by default): [`lua`] loads a `.lua` plug-in in a sandboxed
//!   Lua 5.4 VM, reading its metadata, controls, UI layout, presets, and DSP graph.
//! - With the `rack` feature (enabled by default): [`rack`] chains multiple effects with
//!   lock-free real-time updates between a control thread (`Rack`) and audio thread (`RackVoice`).
//!
//! No Lua runs while audio plays: a plug-in builds its graph once, and the engine runs the
//! compiled Rust program over the sample buffer.
//!
//! This crate opens no files, starts no threads, and has no audio device dependency: hand it a
//! plug-in's text and your audio samples.

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod graph;
#[cfg(feature = "lua")]
pub mod lua;
#[cfg(feature = "rack")]
pub mod rack;
