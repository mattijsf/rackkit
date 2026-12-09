// SPDX-License-Identifier: MPL-2.0

//! The layout a plug-in asks for with `ui { }`: its controls in the order and the groups it
//! wants them in. A plug-in with no such block gets every control in the order declared.
//!
//! The script's `slider`, `toggle`, `choice`, `label` and `group` only write down what they
//! were given (`prelude.lua`); here that is read and checked. A widget given the wrong kind
//! of parameter is refused, and so is an option a widget does not have.

use mlua::{Table, Value};

use super::{message, text, Kind, Param};

/// A part of a plug-in's layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Widget {
    /// One of the plug-in's controls: a slider, a switch or a choice, as its parameter is.
    Control {
        /// The parameter, by its place.
        param: usize,
        /// What to call it here, in place of the parameter's name.
        label: Option<String>,
        /// What to say of it here, in place of the parameter's help.
        help: Option<String>,
    },
    /// A vertical fader for a numeric parameter (e.g. a graphic EQ band or channel strip).
    Fader {
        /// The parameter, by its place.
        param: usize,
        /// What to call it here, in place of the parameter's name.
        label: Option<String>,
        /// What to say of it here, in place of the parameter's help.
        help: Option<String>,
    },
    /// A line of text.
    Label(String),
    /// Controls or groups laid out side-by-side horizontally.
    Row {
        /// What it holds, left to right.
        items: Vec<Widget>,
        /// What to say of the row.
        help: Option<String>,
    },
    /// Controls that belong together, under a title when it has one.
    Group {
        /// The title.
        name: Option<String>,
        /// What it holds, in order.
        items: Vec<Widget>,
        /// The switch that turns the group on, by its parameter's place: it shows with the
        /// title, and the group is dim while it is off.
        enabled_by: Option<usize>,
        /// What to say of the group.
        help: Option<String>,
        /// Whether the group starts collapsed when the host supports collapsible groups.
        collapsed: bool,
    },
}

/// The layout `described` holds; empty when the plug-in has no `ui` block.
pub(super) fn widgets(described: &Table, params: &[Param]) -> Result<Vec<Widget>, String> {
    match described.get::<Value>("ui") {
        Ok(Value::Nil) => Ok(Vec::new()),
        Ok(Value::Table(list)) => items(&list, params),
        _ => Err("ui takes a table of widgets".into()),
    }
}

/// The groups of `widgets`, nested ones too, that a switch turns on: each by its name and
/// the switch's place among the parameters.
pub(super) fn switched(widgets: &[Widget]) -> Vec<(String, usize)> {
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

fn items(list: &Table, params: &[Param]) -> Result<Vec<Widget>, String> {
    let mut widgets = Vec::new();
    for (at, entry) in list.sequence_values::<Value>().enumerate() {
        let not_one = || {
            format!(
                "a ui block may only hold widgets, and item {} is not one",
                at + 1
            )
        };
        let Value::Table(entry) = entry.map_err(|e| message(&e))? else {
            return Err(not_one());
        };
        let kind = text(&entry, "widget").ok_or_else(not_one)?;
        widgets.push(widget(&kind, &entry, params)?);
    }
    Ok(widgets)
}

fn widget(kind: &str, entry: &Table, params: &[Param]) -> Result<Widget, String> {
    match kind {
        "slider" | "toggle" | "choice" => {
            let param = drawn(entry.get::<Value>("param").ok(), kind, kind, params)?;
            let (label, help) = options(entry, &["label", "help"], kind)?;
            Ok(Widget::Control { param, label, help })
        }
        "fader" => {
            let param = drawn(entry.get::<Value>("param").ok(), "slider", "fader", params)?;
            let (label, help) = options(entry, &["label", "help"], kind)?;
            Ok(Widget::Fader { param, label, help })
        }
        "label" => {
            let said = text(entry, "text").ok_or("label takes the text to show")?;
            let (label, _) = options(entry, &["label"], kind)?;
            Ok(Widget::Label(label.unwrap_or(said)))
        }
        "row" => {
            let Ok(Value::Table(list)) = entry.get::<Value>("items") else {
                return Err("row takes a table of widgets".into());
            };
            let (_, help) = options(entry, &["help"], kind)?;
            Ok(Widget::Row {
                items: items(&list, params)?,
                help,
            })
        }
        "group" => {
            let Ok(Value::Table(list)) = entry.get::<Value>("items") else {
                return Err("group takes a name and a table of widgets".into());
            };
            let (label, help) = options(entry, &["label", "help", "enabledBy", "collapsed"], kind)?;
            let (by, collapsed) = match entry.get::<Value>("opts") {
                Ok(Value::Table(opts)) => {
                    let by = match opts.get::<Value>("enabledBy") {
                        Ok(Value::Nil) | Err(_) => None,
                        Ok(by) => Some(drawn(Some(by), "toggle", "enabledBy", params)?),
                    };
                    let collapsed = match opts.get::<Value>("collapsed") {
                        Ok(Value::Nil) | Err(_) => false,
                        Ok(Value::Boolean(b)) => b,
                        Ok(_) => {
                            return Err("group option 'collapsed' must be true or false".into());
                        }
                    };
                    (by, collapsed)
                }
                _ => (None, false),
            };
            Ok(Widget::Group {
                name: label.or_else(|| text(entry, "name")),
                items: items(&list, params)?,
                enabled_by: by,
                help,
                collapsed,
            })
        }
        other => Err(format!("\"{other}\" is not a widget")),
    }
}

/// The place of the parameter behind `handle`, which a widget of `kind` has to be able to
/// draw: a slider a number, a toggle a switch, a choice a choice. `what` names the asker.
fn drawn(handle: Option<Value>, kind: &str, what: &str, params: &[Param]) -> Result<usize, String> {
    let place = match handle {
        Some(Value::Table(handle)) => match handle.get::<Value>("__p") {
            Ok(Value::Integer(place)) if place >= 1 => Some(place as usize - 1),
            _ => None,
        },
        _ => None,
    };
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

/// The `label` and `help` a widget's options give. An option not among `allowed` is refused.
fn options(
    entry: &Table,
    allowed: &[&str],
    what: &str,
) -> Result<(Option<String>, Option<String>), String> {
    let opts = match entry.get::<Value>("opts") {
        Ok(Value::Nil) | Err(_) => return Ok((None, None)),
        Ok(Value::Table(opts)) => opts,
        Ok(_) => return Err(format!("the options of {what} are a table")),
    };
    for pair in opts.pairs::<Value, Value>() {
        let (key, _) = pair.map_err(|e| message(&e))?;
        let name = match &key {
            Value::String(name) => name.to_string_lossy(),
            _ => String::new(),
        };
        if !allowed.contains(&name.as_str()) {
            return Err(format!("{what} has no option '{name}'"));
        }
    }
    Ok((text(&opts, "label"), text(&opts, "help")))
}
