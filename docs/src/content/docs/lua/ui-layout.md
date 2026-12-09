---
title: UI Layout
description: Organizing controls with ui {}, slider, fader, toggle, choice, label, row, group, enabledBy, and collapsed.
---

An optional `ui { ... }` block lets a plug-in arrange its controls into sections, override labels
and tooltips, add explanatory captions, and bind groups to enable switches.

When a script omits `ui { ... }`, the host renders all declared parameters in declaration order.

## Widgets

| Helper | Signature | Allowed `opts` | Notes |
| --- | --- | --- | --- |
| `slider` | `slider(numParam, opts?)` | `label`, `help` | Horizontal slider; must receive a `param.number` handle |
| `fader` | `fader(numParam, opts?)` | `label`, `help` | Vertical console fader; must receive a `param.number` handle (pair with `row` for graphic EQ banks) |
| `toggle` | `toggle(togParam, opts?)` | `label`, `help` | Must receive a `param.toggle` handle |
| `choice` | `choice(chParam, opts?)` | `label`, `help` | Must receive a `param.choice` handle |
| `label` | `label(text, opts?)` | `label` | Static caption or usage note |
| `row` | `row(items, opts?)` | `help` | Horizontal strip arranging faders, groups, or controls side-by-side |
| `group` | `group(title, items, opts?)` | `label`, `help`, `enabledBy`, `collapsed` | Grouped controls under a collapsible heading; groups may nest (`collapsed = true` starts folded) |

Passing the wrong parameter kind (e.g. a `param.toggle` to `slider`) or an unknown option key in
`opts` is refused at `Plugin::load` time.

## Example

```lua
ui {
  group("24-Band Graphic EQ", {
    row({
      fader(b01, { label = "25" }),
      fader(b02, { label = "33" }),
      -- ...
      fader(b24, { label = "18k" }),
    }, { help = "Drag vertically (Shift = fine), double-click to reset." }),
  }),
  row({
    group("Low-Cut", { slider(hpfFreq) }, { enabledBy = hpfOn }),
    group("High-Cut", { slider(lpfFreq) }, { enabledBy = lpfOn }),
  }),
  group("Advanced", {
    slider(qScale),
    label("Sits on top of the active voicing."),
  }, { collapsed = true }),
}
```

### Horizontal rows & vertical fader banks

- When every child of `row({ ... })` is a `fader(...)`, hosts like `rackkit-studio` render them as
  a compact **console fader bank** with scale markings, bipolar fill bars, and horizontal scrolling
  on narrow panes.
- When `row({ ... })` contains `group(...)` widgets, hosts lay them out side-by-side in equal
  columns when horizontal space allows.
- Adding `{ collapsed = true }` to a `group` starts it folded so secondary controls stay out of the
  way until expanded.

## The `enabledBy` contract

A `group` may specify `{ enabledBy = toggleParam }`, where `toggleParam` is a `param.toggle`
handle:

- Hosts display `toggleParam` on the group header and visually dim the group's controls when off.
- `Plugin::load` **verifies that `build(g, ctx)` actually reads `toggleParam`** in the DSP graph.
  If a toggle dims controls in the UI without affecting the audio graph, the plug-in is refused
  with a clear error.
