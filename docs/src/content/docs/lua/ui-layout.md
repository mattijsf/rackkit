---
title: UI Layout
description: Organizing controls with ui {}, slider, toggle, choice, label, group, and enabledBy.
---

An optional `ui { ... }` block lets a plug-in arrange its controls into sections, override labels
and tooltips, add explanatory captions, and bind groups to enable switches.

When a script omits `ui { ... }`, the host renders all declared parameters in declaration order.

## Widgets

| Helper | Signature | Allowed `opts` | Notes |
| --- | --- | --- | --- |
| `slider` | `slider(numParam, opts?)` | `label`, `help` | Must receive a `param.number` handle |
| `toggle` | `toggle(togParam, opts?)` | `label`, `help` | Must receive a `param.toggle` handle |
| `choice` | `choice(chParam, opts?)` | `label`, `help` | Must receive a `param.choice` handle |
| `label` | `label(text, opts?)` | `label` | Static caption or usage note |
| `group` | `group(title, items, opts?)` | `label`, `help`, `enabledBy` | Grouped controls under a heading; groups may nest |

Passing the wrong parameter kind (e.g. a `param.toggle` to `slider`) or an unknown option key in
`opts` is refused at `Plugin::load` time.

## Example

```lua
ui {
  group("Tone", {
    slider(tilt),
    slider(hardness, { label = "Ring", help = "Resonant body emphasis." }),
  }),
  group("Resonance", {
    slider(ringFreq),
    slider(ringGain),
    label("Sits on top of the tone control."),
  }, { enabledBy = ringOn }),
}
```

## The `enabledBy` contract

A `group` may specify `{ enabledBy = toggleParam }`, where `toggleParam` is a `param.toggle`
handle:

- Hosts display `toggleParam` on the group header and visually dim the group's controls when off.
- `Plugin::load` **verifies that `build(g, ctx)` actually reads `toggleParam`** in the DSP graph.
  If a toggle dims controls in the UI without affecting the audio graph, the plug-in is refused
  with a clear error.
