// SPDX-License-Identifier: MPL-2.0

//! Cross-platform real-time audio DSP graph engine scripted in sandboxed Lua.

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod graph;
#[cfg(feature = "lua")]
pub mod lua;
