// SPDX-License-Identifier: MPL-2.0

//! Real-time audio output stream hosting `RackVoice` (`cpal` on native, Web Audio API on `wasm32`).

use std::sync::Arc;

use web_time::Instant;

use crate::engine_bridge::RackVoice;
use crate::sources::{db_to_linear, SignalGenerator, SourceParams};
use crate::telemetry::{TelemetryBlock, TELEMETRY_FRAMES};

/// Commands sent lock-freely from the UI thread to the audio callback.
pub(crate) enum AudioCommand {
    SetSource(SourceParams),
    SetFile(Option<Arc<Vec<f32>>>),
    SeekFile(usize),
    TriggerImpulse,
    ResetGenerator,
    SetBypass(bool),
    SetMasterDb(f32),
    SetSafetyLimiter(bool),
}

/// Active output stream configuration.
#[derive(Debug, Clone)]
pub(crate) struct AudioConfigInfo {
    pub(crate) device_name: String,
    pub(crate) sample_rate: u32,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) channels: usize,
    pub(crate) available_devices: Vec<String>,
    pub(crate) supported_rates: Vec<u32>,
}

/// Initial stream playback settings passed to [`AudioOutput::start`].
pub(crate) struct AudioStartOptions {
    pub(crate) source: SourceParams,
    pub(crate) file: Option<Arc<Vec<f32>>>,
    pub(crate) bypass: bool,
    pub(crate) master_db: f32,
    pub(crate) safety_limiter: bool,
}

/// Preferred sample rates surfaced in the UI dropdown when supported by the backend.
const CANDIDATE_RATES: [u32; 5] = [22_050, 44_100, 48_000, 88_200, 96_000];

#[cfg(not(target_arch = "wasm32"))]
mod backend {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{SampleFormat, Stream, StreamConfig};

    use super::{AudioCommand, AudioConfigInfo, AudioStartOptions, CallbackState, CANDIDATE_RATES};
    use crate::engine_bridge::RackVoice;
    use crate::sources::{db_to_linear, SignalGenerator};
    use crate::telemetry::TelemetryBlock;

    pub(crate) struct OutputDeviceHandle {
        device: cpal::Device,
        supported: cpal::SupportedStreamConfig,
    }

    pub(crate) struct AudioOutput {
        _stream: Stream,
        commands: rtrb::Producer<AudioCommand>,
        retired_files: rtrb::Consumer<std::sync::Arc<Vec<f32>>>,
        pub(crate) telemetry: rtrb::Consumer<TelemetryBlock>,
        pub(crate) info: AudioConfigInfo,
    }

    /// Lists available output device names on the default host.
    pub(crate) fn list_output_devices() -> Vec<String> {
        let host = cpal::default_host();
        let Ok(devices) = host.output_devices() else {
            return Vec::new();
        };
        let mut names: Vec<String> = devices.filter_map(|d| d.name().ok()).collect();
        names.sort();
        names.dedup();
        names
    }

    /// Resolves the output device and effective sample rate before calling `Rack::connect(rate)`.
    pub(crate) fn resolve_output_rate(
        device_name: Option<&str>,
        preferred_rate: Option<u32>,
    ) -> Result<(OutputDeviceHandle, AudioConfigInfo), String> {
        let host = cpal::default_host();
        let available_devices = list_output_devices();

        let device = if let Some(wanted) = device_name {
            host.output_devices()
                .ok()
                .and_then(|mut it| it.find(|d| d.name().ok().as_deref() == Some(wanted)))
                .or_else(|| host.default_output_device())
        } else {
            host.default_output_device()
        }
        .ok_or_else(|| "no audio output device found".to_string())?;

        let resolved_name = device
            .name()
            .unwrap_or_else(|_| "Default Output".to_string());
        let default_cfg = device
            .default_output_config()
            .map_err(|e| format!("could not query default output config: {e}"))?;

        let mut supported_rates = Vec::new();
        if let Ok(configs) = device.supported_output_configs() {
            for range in configs {
                for rate in CANDIDATE_RATES {
                    if rate >= range.min_sample_rate().0 && rate <= range.max_sample_rate().0 {
                        supported_rates.push(rate);
                    }
                }
            }
        }
        supported_rates.push(default_cfg.sample_rate().0);
        supported_rates.sort_unstable();
        supported_rates.dedup();

        let chosen_rate = preferred_rate
            .filter(|r| supported_rates.contains(r))
            .unwrap_or_else(|| {
                // Modern Linux (PipeWire/PulseAudio) runs natively at 48 kHz while ALSA's `default`
                // config often reports 44.1 kHz, forcing unnecessary resampling and extra latency.
                if cfg!(target_os = "linux") && supported_rates.contains(&48_000) {
                    48_000
                } else {
                    default_cfg.sample_rate().0
                }
            });

        let chosen_cfg = pick_config(&device, chosen_rate, default_cfg);
        let info = AudioConfigInfo {
            device_name: resolved_name,
            sample_rate: chosen_cfg.sample_rate().0,
            channels: chosen_cfg.channels() as usize,
            available_devices,
            supported_rates,
        };
        Ok((
            OutputDeviceHandle {
                device,
                supported: chosen_cfg,
            },
            info,
        ))
    }

    fn pick_config(
        device: &cpal::Device,
        target_rate: u32,
        fallback: cpal::SupportedStreamConfig,
    ) -> cpal::SupportedStreamConfig {
        let Ok(configs) = device.supported_output_configs() else {
            return fallback;
        };
        let mut best: Option<cpal::SupportedStreamConfig> = None;
        for range in configs {
            if target_rate < range.min_sample_rate().0 || target_rate > range.max_sample_rate().0 {
                continue;
            }
            let candidate = range.with_sample_rate(cpal::SampleRate(target_rate));
            let score = |cfg: &cpal::SupportedStreamConfig| -> u8 {
                let fmt = u8::from(cfg.sample_format() == SampleFormat::F32) * 4;
                let ch = match cfg.channels() {
                    2 => 3,
                    n if n > 2 => 2,
                    _ => 1,
                };
                fmt + ch
            };
            if best.as_ref().is_none_or(|b| score(&candidate) > score(b)) {
                best = Some(candidate);
            }
        }
        best.unwrap_or(fallback)
    }

    impl AudioOutput {
        #[allow(clippy::needless_pass_by_value)]
        pub(crate) fn start(
            handle: OutputDeviceHandle,
            info: AudioConfigInfo,
            voice: RackVoice,
            options: AudioStartOptions,
        ) -> Result<Self, String> {
            let (cmd_tx, cmd_rx) = rtrb::RingBuffer::new(256);
            let (file_ret_tx, file_ret_rx) = rtrb::RingBuffer::new(16);
            let (tel_tx, tel_rx) = rtrb::RingBuffer::new(64);

            let mut gen = SignalGenerator::new(options.source, info.sample_rate);
            gen.set_file(options.file);

            let mut state = CallbackState {
                voice,
                gen,
                commands: cmd_rx,
                retired_files: file_ret_tx,
                telemetry: tel_tx,
                sample_rate: info.sample_rate,
                out_channels: info.channels.max(1),
                bypass: options.bypass,
                bypass_mix: if options.bypass { 0.0 } else { 1.0 },
                master_gain: db_to_linear(options.master_db),
                safety_limiter: options.safety_limiter,
                current_file: None,
            };

            let mut config: StreamConfig = handle.supported.clone().into();
            if cfg!(target_os = "linux") {
                if let cpal::SupportedBufferSize::Range { min, max } =
                    handle.supported.buffer_size()
                {
                    // On ALSA, `Fixed(N)` sets total ring-buffer size (typically 4 periods of N/4);
                    // 4096 frames yields ~1024-frame periods matching PipeWire's default quantum.
                    config.buffer_size = cpal::BufferSize::Fixed(4096_u32.clamp(*min, *max));
                }
            }
            let err_fn = |err| {
                eprintln!("rackkit-studio audio stream error: {err}");
            };

            let stream = match handle.supported.sample_format() {
                SampleFormat::F32 => handle.device.build_output_stream(
                    &config,
                    move |data: &mut [f32], _| state.render(data, |s| s),
                    err_fn,
                    None,
                ),
                SampleFormat::I16 => handle.device.build_output_stream(
                    &config,
                    move |data: &mut [i16], _| {
                        state.render(data, |s| (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16);
                    },
                    err_fn,
                    None,
                ),
                SampleFormat::U16 => handle.device.build_output_stream(
                    &config,
                    move |data: &mut [u16], _| {
                        state.render(data, |s| {
                            ((s.clamp(-1.0, 1.0) * 0.5 + 0.5) * f32::from(u16::MAX)) as u16
                        });
                    },
                    err_fn,
                    None,
                ),
                other => return Err(format!("unsupported sample format: {other:?}")),
            }
            .map_err(|e| format!("could not build output stream: {e}"))?;

            stream
                .play()
                .map_err(|e| format!("could not start output stream: {e}"))?;

            Ok(Self {
                _stream: stream,
                commands: cmd_tx,
                retired_files: file_ret_rx,
                telemetry: tel_rx,
                info,
            })
        }

        pub(crate) fn send(&mut self, command: AudioCommand) {
            self.reclaim_retired();
            let _ = self.commands.push(command);
        }

        pub(crate) fn reclaim_retired(&mut self) {
            while self.retired_files.pop().is_ok() {}
        }

        #[allow(clippy::unused_self)]
        pub(crate) fn resume_if_suspended(&self) {}
    }
}

#[cfg(target_arch = "wasm32")]
mod backend {
    use std::sync::Arc;

    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::prelude::wasm_bindgen;
    use wasm_bindgen::{JsCast as _, JsValue};
    use web_sys::{
        AudioContext, AudioContextOptions, AudioContextState, AudioProcessingEvent,
        ScriptProcessorNode,
    };
    use web_time::Instant;

    #[wasm_bindgen]
    extern "C" {
        fn rackkit_perf_audio(cb_ms: f32);
        fn rackkit_is_mobile() -> bool;
    }

    use super::{AudioCommand, AudioConfigInfo, AudioStartOptions, CallbackState, CANDIDATE_RATES};
    use crate::engine_bridge::RackVoice;
    use crate::sources::{db_to_linear, SignalGenerator};
    use crate::telemetry::TelemetryBlock;

    /// Desktop keeps 512 frames (~10.7 ms @ 48 kHz) for crisp 60–165 Hz analyzers.
    /// Mobile uses 2048 frames (~42.7 ms @ 48 kHz) + `"playback"` latency hint so main-thread
    /// WebGL2 repaints, touch events, and GC pauses don't underrun `ScriptProcessorNode`.
    const WEB_AUDIO_DESKTOP_BUFFER_FRAMES: u32 = 512;
    const WEB_AUDIO_MOBILE_BUFFER_FRAMES: u32 = 2048;

    fn web_audio_buffer_frames() -> u32 {
        if rackkit_is_mobile() {
            WEB_AUDIO_MOBILE_BUFFER_FRAMES
        } else {
            WEB_AUDIO_DESKTOP_BUFFER_FRAMES
        }
    }

    pub(crate) struct OutputDeviceHandle {
        ctx: AudioContext,
    }

    pub(crate) struct AudioOutput {
        ctx: AudioContext,
        node: ScriptProcessorNode,
        _closure: Closure<dyn FnMut(AudioProcessingEvent)>,
        commands: rtrb::Producer<AudioCommand>,
        retired_files: rtrb::Consumer<Arc<Vec<f32>>>,
        pub(crate) telemetry: rtrb::Consumer<TelemetryBlock>,
        pub(crate) info: AudioConfigInfo,
    }

    impl Drop for AudioOutput {
        fn drop(&mut self) {
            self.node.set_onaudioprocess(None);
            let _ = self.node.disconnect();
            let _ = self.ctx.close();
        }
    }

    pub(crate) fn resolve_output_rate(
        _device_name: Option<&str>,
        preferred_rate: Option<u32>,
    ) -> Result<(OutputDeviceHandle, AudioConfigInfo), String> {
        let mobile = rackkit_is_mobile();
        let opts = AudioContextOptions::new();
        if mobile {
            opts.set_latency_hint(&JsValue::from_str("playback"));
        }
        if let Some(rate) = preferred_rate {
            opts.set_sample_rate(rate as f32);
        }
        let ctx = if mobile || preferred_rate.is_some() {
            AudioContext::new_with_context_options(&opts)
                .or_else(|_| AudioContext::new())
                .map_err(|e| format!("could not create Web AudioContext: {e:?}"))?
        } else {
            AudioContext::new().map_err(|e| format!("could not create Web AudioContext: {e:?}"))?
        };
        let actual_rate = ctx.sample_rate().round() as u32;
        let mut supported_rates = CANDIDATE_RATES.to_vec();
        if !supported_rates.contains(&actual_rate) {
            supported_rates.push(actual_rate);
            supported_rates.sort_unstable();
        }
        let device_name = "Web Audio".to_string();
        let info = AudioConfigInfo {
            device_name: device_name.clone(),
            sample_rate: actual_rate,
            available_devices: vec![device_name],
            supported_rates,
        };
        Ok((OutputDeviceHandle { ctx }, info))
    }

    impl AudioOutput {
        #[allow(clippy::needless_pass_by_value)]
        pub(crate) fn start(
            handle: OutputDeviceHandle,
            info: AudioConfigInfo,
            voice: RackVoice,
            options: AudioStartOptions,
        ) -> Result<Self, String> {
            let (cmd_tx, cmd_rx) = rtrb::RingBuffer::new(256);
            let (file_ret_tx, file_ret_rx) = rtrb::RingBuffer::new(16);
            let (tel_tx, tel_rx) = rtrb::RingBuffer::new(64);

            let mut gen = SignalGenerator::new(options.source, info.sample_rate);
            gen.set_file(options.file);

            let mut state = CallbackState {
                voice,
                gen,
                commands: cmd_rx,
                retired_files: file_ret_tx,
                telemetry: tel_tx,
                sample_rate: info.sample_rate,
                out_channels: 2,
                bypass: options.bypass,
                bypass_mix: if options.bypass { 0.0 } else { 1.0 },
                master_gain: db_to_linear(options.master_db),
                safety_limiter: options.safety_limiter,
                current_file: None,
            };

            let buf_frames = web_audio_buffer_frames();
            let node = handle
                .ctx
                .create_script_processor_with_buffer_size_and_number_of_input_channels_and_number_of_output_channels(
                    buf_frames,
                    0,
                    2,
                )
                .map_err(|e| format!("could not create Web Audio ScriptProcessorNode: {e:?}"))?;

            let mut interleaved = vec![0.0_f32; buf_frames as usize * 2];
            let mut left = vec![0.0_f32; buf_frames as usize];
            let mut right = vec![0.0_f32; buf_frames as usize];

            let closure = Closure::wrap(Box::new(move |ev: AudioProcessingEvent| {
                let cb_start = Instant::now();
                let Ok(out_buf) = ev.output_buffer() else {
                    return;
                };
                let frames = out_buf.length() as usize;
                if interleaved.len() < frames * 2 {
                    interleaved.resize(frames * 2, 0.0);
                    left.resize(frames, 0.0);
                    right.resize(frames, 0.0);
                }
                state.render(&mut interleaved[..frames * 2], |s| s);
                for f in 0..frames {
                    left[f] = interleaved[f * 2];
                    right[f] = interleaved[f * 2 + 1];
                }
                let _ = out_buf.copy_to_channel(&left[..frames], 0);
                if out_buf.number_of_channels() > 1 {
                    let _ = out_buf.copy_to_channel(&right[..frames], 1);
                }
                rackkit_perf_audio(cb_start.elapsed().as_secs_f32() * 1000.0);
            }) as Box<dyn FnMut(AudioProcessingEvent)>);

            node.set_onaudioprocess(Some(closure.as_ref().unchecked_ref()));
            node.connect_with_audio_node(&handle.ctx.destination())
                .map_err(|e| format!("could not connect Web Audio destination: {e:?}"))?;

            Ok(Self {
                ctx: handle.ctx,
                node,
                _closure: closure,
                commands: cmd_tx,
                retired_files: file_ret_rx,
                telemetry: tel_rx,
                info,
            })
        }

        pub(crate) fn send(&mut self, command: AudioCommand) {
            self.reclaim_retired();
            let _ = self.commands.push(command);
        }

        pub(crate) fn reclaim_retired(&mut self) {
            while self.retired_files.pop().is_ok() {}
        }

        pub(crate) fn resume_if_suspended(&self) {
            if self.ctx.state() == AudioContextState::Suspended {
                let _ = self.ctx.resume();
            }
        }
    }
}

pub(crate) use backend::{resolve_output_rate, AudioOutput};

struct CallbackState {
    voice: RackVoice,
    gen: SignalGenerator,
    commands: rtrb::Consumer<AudioCommand>,
    retired_files: rtrb::Producer<Arc<Vec<f32>>>,
    telemetry: rtrb::Producer<TelemetryBlock>,
    sample_rate: u32,
    out_channels: usize,
    bypass: bool,
    /// `1.0` = wet (through rack), `0.0` = dry (bypassed), smoothed over 5 ms.
    bypass_mix: f32,
    master_gain: f32,
    safety_limiter: bool,
    current_file: Option<Arc<Vec<f32>>>,
}

impl CallbackState {
    fn drain_commands(&mut self) {
        while let Ok(cmd) = self.commands.pop() {
            match cmd {
                AudioCommand::SetSource(params) => self.gen.set_params(params),
                AudioCommand::SetFile(file) => {
                    if let Some(old) = self.current_file.replace_or_take(file.clone()) {
                        let _ = self.retired_files.push(old);
                    }
                    self.gen.set_file(file);
                }
                AudioCommand::SeekFile(frame) => self.gen.seek_file(frame),
                AudioCommand::TriggerImpulse => self.gen.trigger_impulse(),
                AudioCommand::ResetGenerator => self.gen.reset(),
                AudioCommand::SetBypass(bypass) => self.bypass = bypass,
                AudioCommand::SetMasterDb(db) => self.master_gain = db_to_linear(db),
                AudioCommand::SetSafetyLimiter(on) => self.safety_limiter = on,
            }
        }
    }

    fn render<T: Copy>(&mut self, output: &mut [T], convert: impl Fn(f32) -> T) {
        self.drain_commands();
        let out_ch = self.out_channels.max(1);
        let total_frames = output.len() / out_ch;
        let fade_step = 1.0 / (0.005 * self.sample_rate as f32).max(1.0);

        let mut offset = 0;
        while offset < total_frames {
            let chunk_frames = (total_frames - offset).min(TELEMETRY_FRAMES);
            let mut dry = [0.0_f32; TELEMETRY_FRAMES * 2];
            let mut wet = [0.0_f32; TELEMETRY_FRAMES * 2];

            let (file_frame, file_finished) = self
                .gen
                .fill(self.sample_rate, &mut dry[..chunk_frames * 2]);
            wet[..chunk_frames * 2].copy_from_slice(&dry[..chunk_frames * 2]);

            let started = Instant::now();
            self.voice.run(&mut wet[..chunk_frames * 2]);
            let dsp_micros = started.elapsed().as_secs_f32() * 1_000_000.0;
            let budget_micros =
                (chunk_frames as f32 / self.sample_rate.max(1) as f32) * 1_000_000.0;

            let mut non_finite = false;
            let mut block = TelemetryBlock {
                frames: chunk_frames,
                dsp_micros,
                budget_micros,
                file_frame,
                file_finished,
                ..TelemetryBlock::default()
            };

            let target_mix = if self.bypass { 0.0 } else { 1.0 };

            for f in 0..chunk_frames {
                let dl = dry[f * 2];
                let dr = dry[f * 2 + 1];
                let mut wl = wet[f * 2];
                let mut wr = wet[f * 2 + 1];
                if !wl.is_finite() {
                    non_finite = true;
                    wl = 0.0;
                }
                if !wr.is_finite() {
                    non_finite = true;
                    wr = 0.0;
                }
                block.dry_l[f] = dl;
                block.dry_r[f] = dr;
                block.wet_l[f] = wl;
                block.wet_r[f] = wr;

                if self.bypass_mix < target_mix {
                    self.bypass_mix = (self.bypass_mix + fade_step).min(target_mix);
                } else if self.bypass_mix > target_mix {
                    self.bypass_mix = (self.bypass_mix - fade_step).max(target_mix);
                }
                let mut out_l = (dl + (wl - dl) * self.bypass_mix) * self.master_gain;
                let mut out_r = (dr + (wr - dr) * self.bypass_mix) * self.master_gain;

                if self.safety_limiter {
                    out_l = soft_limit(out_l);
                    out_r = soft_limit(out_r);
                }

                let dst_base = (offset + f) * out_ch;
                match out_ch {
                    1 => output[dst_base] = convert(f32::midpoint(out_l, out_r)),
                    2 => {
                        output[dst_base] = convert(out_l);
                        output[dst_base + 1] = convert(out_r);
                    }
                    n => {
                        output[dst_base] = convert(out_l);
                        output[dst_base + 1] = convert(out_r);
                        let zero = convert(0.0);
                        for ch in 2..n {
                            output[dst_base + ch] = zero;
                        }
                    }
                }
            }

            block.non_finite_detected = non_finite;
            let _ = self.telemetry.push(block);
            offset += chunk_frames;
        }
    }
}

/// Smoothly limits peaks above `0.92` towards `1.0` so runaway DSP graphs don't blast speakers.
fn soft_limit(x: f32) -> f32 {
    const KNEE: f32 = 0.92;
    let abs = x.abs();
    if abs <= KNEE {
        x
    } else {
        let over = abs - KNEE;
        let room = 1.0 - KNEE;
        let limited = KNEE + (room * over) / (over + room);
        limited.copysign(x)
    }
}

trait OptionReplaceExt<T> {
    fn replace_or_take(&mut self, next: Option<T>) -> Option<T>;
}

impl<T> OptionReplaceExt<T> for Option<T> {
    fn replace_or_take(&mut self, next: Option<T>) -> Option<T> {
        std::mem::replace(self, next)
    }
}
