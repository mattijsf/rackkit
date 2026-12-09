// SPDX-License-Identifier: MPL-2.0

//! Platform bridge for `Plugin`, `Rack`, and `RackVoice`.
//!
//! - On native targets, re-exports `rackkit::lua` and `rackkit::rack` directly.
//! - On `wasm32`, runs the exact same Lua 5.4 `prelude.lua` contract through the browser's
//!   `wasmoon` WASM Lua 5.4 VM, then compiles and executes the resulting graph with the real
//!   `rackkit::graph` Rust engine.

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use rackkit::lua::{Kind, Param, Plugin, Taper, Widget};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use rackkit::rack::{Effect, Rack, RackVoice};

#[cfg(target_arch = "wasm32")]
mod wasm_impl {
    use rackkit::graph::{compile, Arg, Edge, Engine, Graph, Node, ParamRate, Prim, Program};
    use serde_json::{Map, Value};
    use wasm_bindgen::prelude::*;

    const PRELUDE: &str = include_str!("../../src/prelude.lua");

    #[wasm_bindgen]
    extern "C" {
        /// Evaluates `prelude` then `source` in the browser's Lua 5.4 WASM VM and
        /// returns a JSON string: `{"ok": <__rackkit>}` or `{"err": "<message>"}`.
        fn rackkit_eval_lua(
            prelude: &str,
            source: &str,
            sample_rate: u32,
            channels: usize,
            run_build: bool,
        ) -> String;
    }

    const MAX_SOURCE: usize = 256 * 1024;
    const API: i64 = 1;
    const DEFAULT_SMOOTH_MS: f32 = 20.0;
    const UNITS: [&str; 10] = [
        "db",
        "hz",
        "khz",
        "ms",
        "s",
        "pc",
        "semitone12TET",
        "coef",
        "degree",
        "bar",
    ];
    const CHECKED_RATES: [u32; 3] = [44_100, 48_000, 22_050];

    const FADE_MS: f32 = 20.0;
    const COMMANDS: usize = 1024;
    const PART: usize = 512;

    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub(crate) struct Info {
        pub(crate) id: String,
        pub(crate) name: String,
        pub(crate) version: String,
        pub(crate) author: String,
        pub(crate) about: String,
    }

    #[derive(Debug, Clone, PartialEq)]
    pub(crate) enum Kind {
        Number,
        Choice(Vec<(String, f32)>),
        Toggle,
    }

    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub(crate) enum Taper {
        #[default]
        Linear,
        Log,
    }

    #[derive(Debug, Clone, PartialEq)]
    pub(crate) struct Param {
        pub(crate) id: String,
        pub(crate) name: String,
        pub(crate) kind: Kind,
        pub(crate) min: f32,
        pub(crate) max: f32,
        pub(crate) default: f32,
        pub(crate) smooth_ms: f32,
        pub(crate) unit: String,
        pub(crate) taper: Taper,
        pub(crate) help: String,
        pub(crate) scale: f32,
        pub(crate) decimals: Option<u32>,
        pub(crate) zero: String,
    }

    impl Param {
        pub(crate) fn readout(&self, value: f32) -> String {
            if let Kind::Choice(options) = &self.kind {
                return options
                    .iter()
                    .find(|o| o.1 == value)
                    .map(|o| o.0.clone())
                    .unwrap_or_default();
            }
            if self.kind == Kind::Toggle {
                return if value >= 0.5 { "On" } else { "Off" }.to_string();
            }
            if !self.zero.is_empty() && value <= self.min {
                return self.zero.clone();
            }
            if self.scale == 1.0 && (self.unit == "pc" || (self.unit.is_empty() && self.max <= 1.0))
            {
                return format!("{}", (value * 100.0).round() as i64);
            }
            let places = match self.decimals {
                Some(places) => places as usize,
                None => usize::from((self.max - self.min) * self.scale <= 50.0),
            };
            let symbol = match self.unit.as_str() {
                "db" => " dB",
                "hz" => " Hz",
                "khz" => " kHz",
                "ms" => " ms",
                "s" => " s",
                "pc" => " %",
                "semitone12TET" => " st",
                "degree" => "\u{b0}",
                "bar" => " bars",
                _ => "",
            };
            format!("{:.places$}{symbol}", value * self.scale)
        }
    }

    #[derive(Debug, Clone, PartialEq)]
    pub(crate) struct Preset {
        pub(crate) name: String,
        pub(crate) values: Vec<(usize, f32)>,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) enum Widget {
        Control {
            param: usize,
            label: Option<String>,
            help: Option<String>,
        },
        Fader {
            param: usize,
            label: Option<String>,
            help: Option<String>,
        },
        Label(String),
        Row {
            items: Vec<Widget>,
            help: Option<String>,
        },
        Group {
            name: Option<String>,
            items: Vec<Widget>,
            enabled_by: Option<usize>,
            help: Option<String>,
            collapsed: bool,
        },
    }

    #[derive(Debug, Clone, PartialEq)]
    pub(crate) struct Plugin {
        pub(crate) info: Info,
        pub(crate) params: Vec<Param>,
        pub(crate) presets: Vec<Preset>,
        pub(crate) ui: Vec<Widget>,
        source: String,
    }

    impl Plugin {
        pub(crate) fn load(source: &str) -> Result<Plugin, String> {
            if source.len() > MAX_SOURCE {
                return Err(format!("the file is larger than {} KiB", MAX_SOURCE / 1024));
            }
            let described = eval_json(source, 0, 0, false)?;
            let info = parse_info(&described)?;
            let params = parse_params(&described)?;
            let presets = parse_presets(&described, &params)?;
            let ui = parse_ui(&described, &params)?;
            let plugin = Plugin {
                info,
                params,
                presets,
                ui,
                source: source.to_string(),
            };
            for rate in CHECKED_RATES {
                let graph = plugin.graph(rate, 2)?;
                for (group, by) in switched(&plugin.ui) {
                    let reads = |node: &Node| {
                        node.prim == Prim::Param
                            && node
                                .consts
                                .iter()
                                .any(|(key, arg)| key == "index" && *arg == Arg::Num(by as f32))
                    };
                    if !graph.nodes.iter().any(reads) {
                        return Err(format!(
                            "the group '{group}' is switched by '{}', which its graph never reads: \
                             the switch would gray its controls and change nothing that can be heard",
                            plugin.params[by].id
                        ));
                    }
                }
                compile(&graph).map_err(|errors| format!("at {rate} Hz: {}", errors.join("; ")))?;
            }
            Ok(plugin)
        }

        pub(crate) fn build(&self, sample_rate: u32, channels: usize) -> Result<Program, String> {
            let graph = self.graph(sample_rate, channels)?;
            compile(&graph).map_err(|errors| errors.join("; "))
        }

        fn graph(&self, sample_rate: u32, channels: usize) -> Result<Graph, String> {
            let described = eval_json(&self.source, sample_rate, channels, true)?;
            Ok(Graph {
                nodes: parse_nodes(&described)?,
                params: self
                    .params
                    .iter()
                    .map(|p| ParamRate {
                        default: p.default,
                        smooth_ms: p.smooth_ms,
                    })
                    .collect(),
                outputs: parse_outputs(&described)?,
                channels,
                sample_rate,
            })
        }
    }

    fn eval_json(
        source: &str,
        sample_rate: u32,
        channels: usize,
        run_build: bool,
    ) -> Result<Map<String, Value>, String> {
        let raw = rackkit_eval_lua(PRELUDE, source, sample_rate, channels, run_build);
        let parsed: Value = serde_json::from_str(&raw)
            .map_err(|e| format!("Lua bridge returned invalid JSON: {e}"))?;
        if let Some(err) = parsed.get("err").and_then(Value::as_str) {
            return Err(clean_lua_error(err));
        }
        parsed
            .get("ok")
            .and_then(Value::as_object)
            .cloned()
            .ok_or_else(|| "Lua bridge returned an empty descriptor".to_string())
    }

    fn clean_lua_error(raw: &str) -> String {
        let first = raw.lines().next().unwrap_or("the plug-in failed");
        first
            .trim_start_matches("runtime error: ")
            .trim_start_matches("syntax error: ")
            .trim_start_matches("Error: ")
            .to_string()
    }

    fn as_seq(value: Option<&Value>) -> Result<&[Value], String> {
        match value {
            None | Some(Value::Null) => Ok(&[]),
            Some(Value::Array(arr)) => Ok(arr.as_slice()),
            Some(Value::Object(map)) if map.is_empty() => Ok(&[]),
            _ => Err("expected a Lua list table".to_string()),
        }
    }

    fn as_map(value: Option<&Value>) -> Option<&Map<String, Value>> {
        match value {
            Some(Value::Object(map)) => Some(map),
            _ => None,
        }
    }

    fn text(map: &Map<String, Value>, key: &str) -> Option<String> {
        map.get(key)
            .and_then(Value::as_str)
            .map(ToString::to_string)
    }

    fn number(map: &Map<String, Value>, key: &str) -> Option<f32> {
        map.get(key).and_then(Value::as_f64).map(|n| n as f32)
    }

    fn parse_info(described: &Map<String, Value>) -> Result<Info, String> {
        let Some(plugin) = as_map(described.get("plugin")) else {
            return Err("the plug-in has no plugin { } block".into());
        };
        let required = |key: &str| text(plugin, key).ok_or(format!("plugin {{ }} has no {key}"));
        match plugin.get("api") {
            None | Some(Value::Null) => {}
            Some(v) if v.as_i64() == Some(API) => {}
            Some(v) if v.as_f64() == Some(API as f64) => {}
            _ => return Err(format!("the plug-in asks for another api than {API}")),
        }
        Ok(Info {
            id: required("id")?,
            name: required("name")?,
            version: required("version")?,
            author: text(plugin, "author").unwrap_or_default(),
            about: text(plugin, "about").unwrap_or_default(),
        })
    }

    fn parse_params(described: &Map<String, Value>) -> Result<Vec<Param>, String> {
        let list = as_seq(described.get("params"))?;
        let mut params: Vec<Param> = Vec::new();
        for entry in list {
            let t = entry
                .as_object()
                .ok_or_else(|| "a parameter must be a table".to_string())?;
            let id = text(t, "id").ok_or("a parameter has no id")?;
            if params.iter().any(|p| p.id == id) {
                return Err(format!("two parameters are called \"{id}\""));
            }
            let unit = text(t, "unit").unwrap_or_default();
            if !unit.is_empty() && !UNITS.contains(&unit.as_str()) {
                return Err(format!(
                    "parameter \"{id}\": \"{unit}\" is not a unit; it is one of {}",
                    UNITS.join(", ")
                ));
            }
            let display = as_map(t.get("display"));
            let kind = text(t, "kind").unwrap_or_default();
            let mut param = Param {
                name: text(t, "name").unwrap_or_else(|| id.clone()),
                kind: Kind::Number,
                min: number(t, "min").unwrap_or(0.0),
                max: number(t, "max").unwrap_or(1.0),
                default: 0.0,
                smooth_ms: number(t, "smooth").unwrap_or(DEFAULT_SMOOTH_MS).max(0.0),
                unit,
                taper: Taper::Linear,
                help: text(t, "help").unwrap_or_default(),
                scale: display.and_then(|d| number(d, "scale")).unwrap_or(1.0),
                decimals: display
                    .and_then(|d| number(d, "decimals"))
                    .map(|d| d.max(0.0) as u32),
                zero: display.and_then(|d| text(d, "zero")).unwrap_or_default(),
                id,
            };
            let id = &param.id;
            match kind.as_str() {
                "number" => {
                    param.default =
                        number(t, "default").ok_or(format!("parameter \"{id}\" has no default"))?;
                    if param.default < param.min || param.default > param.max {
                        return Err(format!(
                            "parameter \"{id}\": its default is outside its min and max"
                        ));
                    }
                    if let Some(taper) = text(t, "taper") {
                        match taper.as_str() {
                            "linear" => param.taper = Taper::Linear,
                            "log" => {
                                if param.min <= 0.0 {
                                    return Err(format!(
                                        "parameter \"{id}\": log taper needs min above 0"
                                    ));
                                }
                                param.taper = Taper::Log;
                            }
                            other => {
                                return Err(format!(
                                    "parameter \"{id}\": taper is \"{other}\"; it is one of linear, log"
                                ));
                            }
                        }
                    }
                }
                "toggle" => {
                    param.kind = Kind::Toggle;
                    (param.min, param.max) = (0.0, 1.0);
                    param.default = match t.get("default").and_then(Value::as_bool) {
                        Some(on) => f32::from(u8::from(on)),
                        None => {
                            return Err(format!("parameter \"{id}\" has no default: true or false"))
                        }
                    };
                }
                _ => {
                    let Some(options) = as_map(t.get("options")) else {
                        return Err(format!("parameter \"{id}\" has no options"));
                    };
                    let mut found: Vec<(String, f32)> = Vec::new();
                    for (k, v) in options {
                        let val = v.as_f64().ok_or_else(|| {
                            format!("parameter \"{id}\": an option is a name and a number")
                        })? as f32;
                        found.push((k.clone(), val));
                    }
                    if found.is_empty() {
                        return Err(format!("parameter \"{id}\" has no options"));
                    }
                    found.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
                    let default = text(t, "default").ok_or(format!(
                        "parameter \"{id}\" has no default: one of its options' names"
                    ))?;
                    param.default = found
                        .iter()
                        .find(|(name, _)| *name == default)
                        .map(|(_, value)| *value)
                        .ok_or(format!(
                            "parameter \"{id}\": its default \"{default}\" is not one of its options"
                        ))?;
                    param.min = found.first().map_or(0.0, |o| o.1);
                    param.max = found.last().map_or(0.0, |o| o.1);
                    param.smooth_ms = 0.0;
                    param.kind = Kind::Choice(found);
                }
            }
            params.push(param);
        }
        Ok(params)
    }

    fn parse_presets(
        described: &Map<String, Value>,
        params: &[Param],
    ) -> Result<Vec<Preset>, String> {
        let list = as_seq(described.get("presets"))?;
        let mut presets = Vec::new();
        for entry in list {
            let t = entry
                .as_object()
                .ok_or_else(|| "a preset is a table with a name and values".to_string())?;
            let name = text(t, "name").ok_or("a preset has no name")?;
            let Some(given) = as_map(t.get("values")) else {
                return Err(format!("preset \"{name}\" has no values"));
            };
            let mut values = Vec::new();
            for (id, value) in given {
                let index = params.iter().position(|p| p.id == *id).ok_or(format!(
                    "preset \"{name}\" names \"{id}\", which the plug-in does not have"
                ))?;
                let value = if let Some(n) = value.as_f64() {
                    n as f32
                } else if let Some(on) = value.as_bool() {
                    f32::from(u8::from(on))
                } else {
                    return Err(format!(
                        "preset \"{name}\": \"{id}\" is set to something that is not a number, true or false"
                    ));
                };
                values.push((index, value));
            }
            values.sort_by_key(|v| v.0);
            presets.push(Preset { name, values });
        }
        Ok(presets)
    }

    fn parse_ui(described: &Map<String, Value>, params: &[Param]) -> Result<Vec<Widget>, String> {
        match described.get("ui") {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Array(list)) => parse_ui_items(list, params),
            Some(Value::Object(map)) if map.is_empty() => Ok(Vec::new()),
            _ => Err("ui takes a table of widgets".into()),
        }
    }

    fn switched(widgets: &[Widget]) -> Vec<(String, usize)> {
        let mut found = Vec::new();
        for widget in widgets {
            match widget {
                Widget::Group {
                    name,
                    items,
                    enabled_by,
                    ..
                } => {
                    if let Some(by) = enabled_by {
                        found.push((name.clone().unwrap_or_default(), *by));
                    }
                    found.extend(switched(items));
                }
                Widget::Row { items, .. } => {
                    found.extend(switched(items));
                }
                _ => {}
            }
        }
        found
    }

    fn parse_ui_items(list: &[Value], params: &[Param]) -> Result<Vec<Widget>, String> {
        let mut widgets = Vec::new();
        for (at, entry) in list.iter().enumerate() {
            let not_one = || {
                format!(
                    "a ui block may only hold widgets, and item {} is not one",
                    at + 1
                )
            };
            let map = entry.as_object().ok_or_else(not_one)?;
            let kind = text(map, "widget").ok_or_else(not_one)?;
            widgets.push(parse_widget(&kind, map, params)?);
        }
        Ok(widgets)
    }

    fn parse_widget(
        kind: &str,
        entry: &Map<String, Value>,
        params: &[Param],
    ) -> Result<Widget, String> {
        match kind {
            "slider" | "toggle" | "choice" => {
                let param = drawn(entry.get("param"), kind, kind, params)?;
                let (label, help) = widget_options(entry, &["label", "help"], kind)?;
                Ok(Widget::Control { param, label, help })
            }
            "fader" => {
                let param = drawn(entry.get("param"), "slider", "fader", params)?;
                let (label, help) = widget_options(entry, &["label", "help"], kind)?;
                Ok(Widget::Fader { param, label, help })
            }
            "label" => {
                let said = text(entry, "text").ok_or("label takes the text to show")?;
                let (label, _) = widget_options(entry, &["label"], kind)?;
                Ok(Widget::Label(label.unwrap_or(said)))
            }
            "row" => {
                let items_list = as_seq(entry.get("items"))
                    .map_err(|_| "row takes a table of widgets".to_string())?;
                let (_, help) = widget_options(entry, &["help"], kind)?;
                Ok(Widget::Row {
                    items: parse_ui_items(items_list, params)?,
                    help,
                })
            }
            "group" => {
                let items_list = as_seq(entry.get("items"))
                    .map_err(|_| "group takes a name and a table of widgets".to_string())?;
                let (label, help) =
                    widget_options(entry, &["label", "help", "enabledBy", "collapsed"], kind)?;
                let by = match as_map(entry.get("opts")).and_then(|o| o.get("enabledBy")) {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(drawn(Some(v), "toggle", "enabledBy", params)?),
                };
                let collapsed = match as_map(entry.get("opts")).and_then(|o| o.get("collapsed")) {
                    None | Some(Value::Null) => false,
                    Some(Value::Bool(b)) => *b,
                    Some(_) => {
                        return Err("group option 'collapsed' must be true or false".into());
                    }
                };
                Ok(Widget::Group {
                    name: label.or_else(|| text(entry, "name")),
                    items: parse_ui_items(items_list, params)?,
                    enabled_by: by,
                    help,
                    collapsed,
                })
            }
            other => Err(format!("\"{other}\" is not a widget")),
        }
    }

    fn drawn(
        handle: Option<&Value>,
        kind: &str,
        what: &str,
        params: &[Param],
    ) -> Result<usize, String> {
        let place = handle
            .and_then(Value::as_object)
            .and_then(|m| m.get("__p"))
            .and_then(Value::as_i64)
            .filter(|&p| p >= 1)
            .map(|p| p as usize - 1);
        let found = place.and_then(|place| Some((place, params.get(place)?)));
        let Some((place, param)) = found else {
            return Err(format!(
                "{what} needs a parameter, and was given something else"
            ));
        };
        let (is, a) = match &param.kind {
            Kind::Number => ("slider", "a number"),
            Kind::Toggle => ("toggle", "a toggle"),
            Kind::Choice(_) => ("choice", "a choice"),
        };
        if is != kind {
            return Err(format!("{what} cannot draw '{}', which is {a}", param.id));
        }
        Ok(place)
    }

    fn widget_options(
        entry: &Map<String, Value>,
        allowed: &[&str],
        what: &str,
    ) -> Result<(Option<String>, Option<String>), String> {
        let opts = match entry.get("opts") {
            None | Some(Value::Null) => return Ok((None, None)),
            Some(Value::Object(opts)) => opts,
            Some(Value::Array(arr)) if arr.is_empty() => return Ok((None, None)),
            Some(_) => return Err(format!("the options of {what} are a table")),
        };
        for key in opts.keys() {
            if !allowed.contains(&key.as_str()) {
                return Err(format!("{what} has no option '{key}'"));
            }
        }
        Ok((text(opts, "label"), text(opts, "help")))
    }

    fn parse_edge(value: &Value) -> Result<Edge, String> {
        let map = value
            .as_object()
            .ok_or_else(|| "the graph names something that is not a node".to_string())?;
        if let Some(c) = number(map, "c") {
            return Ok(Edge::Const(c));
        }
        match map.get("n").and_then(Value::as_i64) {
            Some(n) if n >= 0 => Ok(Edge::Node(n as usize)),
            _ => Err("the graph names something that is not a node".into()),
        }
    }

    fn parse_nodes(described: &Map<String, Value>) -> Result<Vec<Node>, String> {
        let list = as_seq(described.get("nodes"))?;
        let mut nodes = Vec::new();
        for entry in list {
            let t = entry
                .as_object()
                .ok_or_else(|| "a graph node must be a table".to_string())?;
            let name = text(t, "prim").unwrap_or_default();
            let prim = Prim::named(&name).ok_or(format!("g.{name} is not a primitive"))?;
            let mut edges = Vec::new();
            if let Some(given) = as_map(t.get("edges")) {
                for (key, val) in given {
                    edges.push((key.clone(), parse_edge(val)?));
                }
            }
            let mut consts = Vec::new();
            if let Some(given) = as_map(t.get("consts")) {
                for (key, val) in given {
                    let arg = if let Some(n) = val.as_f64() {
                        Arg::Num(n as f32)
                    } else if let Some(s) = val.as_str() {
                        Arg::Text(s.to_string())
                    } else {
                        return Err(format!("\"{key}\" of g.{name} is a number or a word"));
                    };
                    consts.push((key.clone(), arg));
                }
            }
            edges.sort_by(|a, b| a.0.cmp(&b.0));
            consts.sort_by(|a, b| a.0.cmp(&b.0));
            nodes.push(Node {
                prim,
                edges,
                consts,
            });
        }
        Ok(nodes)
    }

    fn parse_outputs(described: &Map<String, Value>) -> Result<Vec<Edge>, String> {
        let list = as_seq(described.get("outputs"))?;
        list.iter().map(parse_edge).collect()
    }

    #[derive(Debug, Clone)]
    pub(crate) struct Effect {
        pub(crate) plugin: Plugin,
        pub(crate) on: bool,
        pub(crate) values: Vec<f32>,
        pub(crate) error: String,
    }

    enum Command {
        Chain(Box<Chain>),
        Value {
            effect: usize,
            index: usize,
            value: f32,
        },
        Settle {
            effect: usize,
        },
        On {
            effect: usize,
            on: bool,
        },
    }

    struct Stage {
        effect: usize,
        engine: Engine,
        on: bool,
        mix: f32,
    }

    struct Chain {
        stages: Vec<Stage>,
        fade: f32,
    }

    pub(crate) struct RackVoice {
        commands: rtrb::Consumer<Command>,
        done: rtrb::Producer<Box<Chain>>,
        chain: Option<Box<Chain>>,
    }

    impl RackVoice {
        pub(crate) fn run(&mut self, samples: &mut [f32]) {
            while let Ok(command) = self.commands.pop() {
                match command {
                    Command::Chain(chain) => {
                        if let Some(old) = self.chain.replace(chain) {
                            let _ = self.done.push(old);
                        }
                    }
                    Command::Value {
                        effect,
                        index,
                        value,
                    } => {
                        if let Some(stage) = self.stage(effect) {
                            stage.engine.set_parameter(index, value);
                        }
                    }
                    Command::Settle { effect } => {
                        if let Some(stage) = self.stage(effect) {
                            stage.engine.settle();
                        }
                    }
                    Command::On { effect, on } => {
                        if let Some(stage) = self.stage(effect) {
                            if on && stage.mix == 0.0 {
                                stage.engine.clear();
                            }
                            stage.on = on;
                        }
                    }
                }
            }
            let Some(chain) = &mut self.chain else {
                return;
            };
            let fade = chain.fade;
            for stage in &mut chain.stages {
                if !stage.on && stage.mix == 0.0 {
                    continue;
                }
                let target = if stage.on { 1.0 } else { 0.0 };
                for part in samples.chunks_mut(PART) {
                    let even = part.len() / 2 * 2;
                    let part = &mut part[..even];
                    if stage.mix == 1.0 && target == 1.0 {
                        stage.engine.run(part);
                        continue;
                    }
                    let mut dry = [0.0_f32; PART];
                    dry[..part.len()].copy_from_slice(part);
                    stage.engine.run(part);
                    for (frame, dry) in part.chunks_exact_mut(2).zip(dry.chunks_exact(2)) {
                        if stage.mix != target {
                            stage.mix = if stage.on {
                                (stage.mix + fade).min(1.0)
                            } else {
                                (stage.mix - fade).max(0.0)
                            };
                        }
                        if stage.mix < 1.0 {
                            frame[0] = dry[0] + (frame[0] - dry[0]) * stage.mix;
                            frame[1] = dry[1] + (frame[1] - dry[1]) * stage.mix;
                        }
                    }
                }
            }
        }

        fn stage(&mut self, effect: usize) -> Option<&mut Stage> {
            self.chain
                .as_mut()?
                .stages
                .iter_mut()
                .find(|s| s.effect == effect)
        }
    }

    struct Link {
        commands: rtrb::Producer<Command>,
        done: rtrb::Consumer<Box<Chain>>,
        sample_rate: u32,
    }

    #[derive(Default)]
    pub(crate) struct Rack {
        effects: Vec<Effect>,
        link: Option<Link>,
        behind: bool,
    }

    impl Rack {
        pub(crate) fn effects(&self) -> &[Effect] {
            &self.effects
        }

        pub(crate) fn add(&mut self, source: &str) -> Result<usize, String> {
            let plugin = Plugin::load(source)?;
            let mut effect = Effect {
                values: plugin.params.iter().map(|p| p.default).collect(),
                plugin,
                on: false,
                error: String::new(),
            };
            let at = if let Some(at) = self
                .effects
                .iter()
                .position(|e| e.plugin.info.id == effect.plugin.info.id)
            {
                let old = &self.effects[at];
                effect.on = old.on;
                for (param, value) in effect.plugin.params.iter().zip(&mut effect.values) {
                    if let Some(i) = old.plugin.params.iter().position(|p| p.id == param.id) {
                        *value = old.values[i];
                    }
                }
                self.effects[at] = effect;
                at
            } else {
                self.effects.push(effect);
                self.effects.len() - 1
            };
            self.rebuild();
            Ok(at)
        }

        pub(crate) fn state(&self) -> String {
            self.effects
                .iter()
                .map(|effect| {
                    let values: Vec<String> = effect
                        .plugin
                        .params
                        .iter()
                        .zip(&effect.values)
                        .map(|(param, value)| format!("{}={value}", param.id))
                        .collect();
                    format!(
                        "{}\t{}\t{}\n",
                        effect.plugin.info.id,
                        u8::from(effect.on),
                        values.join("\t")
                    )
                })
                .collect()
        }

        pub(crate) fn restore(&mut self, state: &str) {
            for line in state.lines() {
                let mut parts = line.split('\t');
                let (Some(id), Some(on)) = (parts.next(), parts.next()) else {
                    continue;
                };
                let Some(index) = self.effects.iter().position(|e| e.plugin.info.id == id) else {
                    continue;
                };
                for part in parts {
                    let Some((param, value)) = part.split_once('=') else {
                        continue;
                    };
                    let place = self.effects[index]
                        .plugin
                        .params
                        .iter()
                        .position(|p| p.id == param);
                    if let (Some(place), Ok(value)) = (place, value.parse::<f32>()) {
                        self.set_value(index, place, value);
                    }
                }
                self.send(Command::Settle { effect: index });
                self.set_on(index, on == "1");
            }
        }

        pub(crate) fn remove(&mut self, index: usize) {
            if index < self.effects.len() {
                self.effects.remove(index);
                self.rebuild();
            }
        }

        pub(crate) fn set_on(&mut self, index: usize, on: bool) {
            if let Some(effect) = self.effects.get_mut(index) {
                effect.on = on;
                self.send(Command::On { effect: index, on });
            }
        }

        pub(crate) fn set_value(&mut self, index: usize, param: usize, value: f32) {
            let Some(effect) = self.effects.get_mut(index) else {
                return;
            };
            let Some(spec) = effect.plugin.params.get(param) else {
                return;
            };
            let value = match &spec.kind {
                Kind::Number => value.clamp(spec.min, spec.max),
                Kind::Toggle => f32::from(u8::from(value >= 0.5)),
                Kind::Choice(options) => options
                    .iter()
                    .map(|o| o.1)
                    .min_by(|a, b| (a - value).abs().total_cmp(&(b - value).abs()))
                    .unwrap_or(value),
            };
            if !value.is_finite() {
                return;
            }
            effect.values[param] = value;
            self.send(Command::Value {
                effect: index,
                index: param,
                value,
            });
        }

        pub(crate) fn apply_preset(&mut self, index: usize, preset: usize) {
            let Some(values) = self
                .effects
                .get(index)
                .and_then(|e| e.plugin.presets.get(preset))
                .map(|p| p.values.clone())
            else {
                return;
            };
            for (param, value) in values {
                self.set_value(index, param, value);
            }
            self.send(Command::Settle { effect: index });
        }

        pub(crate) fn reset(&mut self, index: usize) {
            let Some(defaults) = self.effects.get(index).map(|e| {
                e.plugin
                    .params
                    .iter()
                    .map(|p| p.default)
                    .collect::<Vec<_>>()
            }) else {
                return;
            };
            for (param, value) in defaults.into_iter().enumerate() {
                self.set_value(index, param, value);
            }
            self.send(Command::Settle { effect: index });
        }

        pub(crate) fn connect(&mut self, sample_rate: u32) -> RackVoice {
            let (commands, incoming) = rtrb::RingBuffer::new(COMMANDS);
            let (done, collected) = rtrb::RingBuffer::new(16);
            self.link = Some(Link {
                commands,
                done: collected,
                sample_rate,
            });
            self.rebuild();
            RackVoice {
                commands: incoming,
                done,
                chain: None,
            }
        }

        pub(crate) fn collect(&mut self) {
            if let Some(link) = &mut self.link {
                while link.done.pop().is_ok() {}
                if self.behind && link.commands.slots() > COMMANDS / 2 {
                    self.behind = false;
                    self.rebuild();
                }
            }
        }

        fn rebuild(&mut self) {
            let Some(rate) = self.link.as_ref().map(|l| l.sample_rate) else {
                return;
            };
            let mut stages = Vec::new();
            for (index, effect) in self.effects.iter_mut().enumerate() {
                match effect.plugin.build(rate, 2) {
                    Ok(program) => {
                        effect.error.clear();
                        let mut engine = Engine::new(program);
                        for (param, value) in effect.values.iter().enumerate() {
                            engine.set_parameter(param, *value);
                        }
                        engine.settle();
                        stages.push(Stage {
                            effect: index,
                            engine,
                            on: effect.on,
                            mix: if effect.on { 1.0 } else { 0.0 },
                        });
                    }
                    Err(message) => effect.error = message,
                }
            }
            let fade = 1.0 / (FADE_MS / 1000.0 * rate as f32).max(1.0);
            self.send(Command::Chain(Box::new(Chain { stages, fade })));
        }

        fn send(&mut self, command: Command) {
            if let Some(link) = &mut self.link {
                while link.done.pop().is_ok() {}
                if link.commands.push(command).is_err() {
                    self.behind = true;
                }
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) use wasm_impl::{Effect, Kind, Param, Plugin, Rack, RackVoice, Taper, Widget};
