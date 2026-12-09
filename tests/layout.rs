// SPDX-License-Identifier: MPL-2.0

//! The layout a plug-in asks for with `ui { }`: what is read from it, and what is refused.

use rackkit::lua::{Plugin, Taper, Widget};

/// A plug-in with `body` between its `plugin` block and a `build` whose every channel is
/// `out`, a Lua expression over `g`, the channel `c` and the body's locals.
fn plugin(body: &str, out: &str) -> Result<Plugin, String> {
    Plugin::load(&format!(
        r#"
        plugin {{ id = "test.layout", name = "Layout", version = "1" }}
        {body}
        function build(g, ctx)
          local o = {{}}
          for c = 0, ctx.channels - 1 do o[c] = {out} end
          return o
        end
        "#
    ))
}

/// The layout of a plug-in that passes its sound on.
fn layout(body: &str) -> Vec<Widget> {
    plugin(body, "g.input(c)").expect("it loads").ui
}

/// Why a plug-in that passes its sound on is refused.
fn refusal(body: &str) -> String {
    plugin(body, "g.input(c)").expect_err("it is refused")
}

fn control(param: usize) -> Widget {
    Widget::Control {
        param,
        label: None,
        help: None,
    }
}

#[test]
fn a_plug_in_without_a_ui_block_has_no_layout() {
    assert!(layout(r#"local a = param.number { id = "a", default = 0 }"#).is_empty());
}

#[test]
fn widgets_keep_their_order_and_a_group_holds_what_is_in_it() {
    let ui = layout(
        r#"
        local a = param.number { id = "a", default = 0 }
        local b = param.toggle { id = "b", default = true }
        local m = param.choice { id = "m", options = { Low = 0, High = 1 }, default = "Low" }
        ui {
          slider(a), label("in between"), toggle(b),
          group("Output", { choice(m) }),
          group(nil, { slider(a, { label = "Called this here", help = "and explained so" }) }),
          group("Named", {}, { label = "Renamed", help = "why" }),
        }
        "#,
    );
    let plain = |name: Option<&str>, items: Vec<Widget>, help: Option<&str>| Widget::Group {
        name: name.map(str::to_string),
        items,
        enabled_by: None,
        help: help.map(str::to_string),
        collapsed: false,
    };
    let renamed = Widget::Control {
        param: 0,
        label: Some("Called this here".into()),
        help: Some("and explained so".into()),
    };
    assert_eq!(
        ui,
        [
            control(0),
            Widget::Label("in between".into()),
            control(1),
            plain(Some("Output"), vec![control(2)], None),
            plain(None, vec![renamed], None),
            plain(Some("Renamed"), vec![], Some("why")),
        ]
    );
}

#[test]
fn a_group_is_switched_by_a_toggle_its_graph_reads() {
    let body = r#"
        local on = param.toggle { id = "on", default = true }
        local a = param.number { id = "a", default = 0 }
        ui { group("Outer", { group("Room", { slider(a) }, { enabledBy = on }) }) }
    "#;
    let loaded = plugin(body, "g.crossfade(g.input(c), g.mul(g.input(c), a), on)");
    let ui = loaded.expect("the bypass is written in build").ui;
    let Widget::Group { items, .. } = &ui[0] else {
        panic!("a group");
    };
    assert!(matches!(
        &items[0],
        Widget::Group {
            enabled_by: Some(0),
            ..
        }
    ));
    // with a graph that never reads the switch it would gray the group and change nothing
    let why = refusal(body);
    assert!(
        why.contains("the group 'Room' is switched by 'on', which its graph never reads"),
        "{why}"
    );
}

#[test]
fn a_widget_draws_only_its_own_kind_of_parameter() {
    let params = r#"
        local a = param.number { id = "a", default = 0 }
        local b = param.toggle { id = "b", default = true }
        local m = param.choice { id = "m", options = { Low = 0, High = 1 }, default = "Low" }
    "#;
    for (ui, why) in [
        ("slider(b)", "slider cannot draw 'b', which is a toggle"),
        ("fader(b)", "fader cannot draw 'b', which is a toggle"),
        ("toggle(m)", "toggle cannot draw 'm', which is a choice"),
        ("choice(a)", "choice cannot draw 'a', which is a number"),
        ("slider(7)", "slider needs a parameter"),
        ("slider()", "slider needs a parameter"),
        (
            "group('G', { slider(a) }, { enabledBy = a })",
            "enabledBy cannot draw 'a', which is a number",
        ),
        (
            "group('G', {}, { enabledBy = 'b' })",
            "enabledBy needs a parameter",
        ),
    ] {
        let refused = refusal(&format!("{params} ui {{ {ui} }}"));
        assert!(refused.contains(why), "{ui}: {refused}");
    }
}

#[test]
fn what_is_not_a_widget_or_not_an_option_is_refused() {
    let a = r#"local a = param.number { id = "a", default = 0 }"#;
    for (ui, why) in [
        (
            r#"ui { "just a string" }"#,
            "may only hold widgets, and item 1 is not one",
        ),
        ("ui { slider(a), {} }", "item 2 is not one"),
        ("ui(3)", "ui takes a table of widgets"),
        (
            "ui { slider(a, { color = 'red' }) }",
            "slider has no option 'color'",
        ),
        (
            "ui { label('x', { help = 'no' }) }",
            "label has no option 'help'",
        ),
        (
            "ui { slider(a, { enabledBy = a }) }",
            "slider has no option 'enabledBy'",
        ),
        (
            "ui { group('G', { slider(a) }, { hidden = true }) }",
            "group has no option 'hidden'",
        ),
        (
            "ui { group('G', 4) }",
            "group takes a name and a table of widgets",
        ),
    ] {
        let refused = refusal(&format!("{a} {ui}"));
        assert!(refused.contains(why), "{ui}: {refused}");
    }
}

#[test]
fn the_example_with_a_layout_loads_as_written() {
    let file =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ui_layout.lua");
    let layout_plugin = Plugin::load(&std::fs::read_to_string(file).unwrap()).unwrap();
    let names: Vec<_> = layout_plugin
        .ui
        .iter()
        .map(|widget| match widget {
            Widget::Group {
                name,
                items,
                enabled_by,
                ..
            } => (name.clone().unwrap_or_default(), items.len(), *enabled_by),
            _ => panic!("two groups"),
        })
        .collect();
    assert_eq!(
        names,
        [
            ("Tone".to_string(), 2, None),
            ("Resonance".to_string(), 3, Some(2))
        ]
    );
}

#[test]
fn faders_rows_collapsed_groups_and_log_taper_parse_and_validate() {
    let loaded = plugin(
        r#"
        local freq = param.number { id = "freq", min = 20, max = 20000, default = 1000, taper = "log" }
        local gain = param.number { id = "gain", min = -12, max = 12, default = 0 }
        ui {
          row({ fader(gain, { label = "1k" }) }, { help = "Band strip" }),
          group("Advanced", { slider(freq) }, { collapsed = true }),
        }
        "#,
        "g.input(c)",
    )
    .expect("valid fader, row, collapsed group, and log taper");

    assert_eq!(loaded.params[0].taper, Taper::Log);
    assert_eq!(loaded.params[1].taper, Taper::Linear);
    assert_eq!(
        loaded.ui,
        [
            Widget::Row {
                items: vec![Widget::Fader {
                    param: 1,
                    label: Some("1k".into()),
                    help: None,
                }],
                help: Some("Band strip".into()),
            },
            Widget::Group {
                name: Some("Advanced".into()),
                items: vec![control(0)],
                enabled_by: None,
                help: None,
                collapsed: true,
            },
        ]
    );

    // Invalid log taper (min <= 0), unknown taper word, and non-boolean collapsed are refused.
    assert!(refusal(
        r#"local a = param.number { id = "a", min = 0, max = 10, default = 1, taper = "log" }"#
    )
    .contains("min above 0"));
    assert!(refusal(
        r#"local a = param.number { id = "a", min = 1, max = 10, default = 1, taper = "cubic" }"#
    )
    .contains("cubic"));
    assert!(refusal(
        r#"local a = param.number { id = "a", default = 0 }
               ui { group("G", { slider(a) }, { collapsed = "yes" }) }"#
    )
    .contains("collapsed"));
}
