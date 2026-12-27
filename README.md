# Dunit-WM

Dunit-WM is the native userspace window manager, compositor and desktop shell of [DunitOS](https://github.com/DunitOS/dunit-os). It manages windows, focus, input routing, client buffers, damage-aware composition, shell surfaces and native animations.

## Building and testing

Dunit-WM targets DunitOS, not Linux/X11/Wayland. Its Rust crate is deliberately named `gui_server` for compatibility with the native service, packaging and existing diagnostics. The supported build is through the matching DunitOS checkout, which pins this repository as a submodule at `userspace/system_apps/gui_server`. From the DunitOS root:

```sh
git submodule update --init --recursive
python3 tools/qemu_test.py --build --config limine_test_gui.conf \
  --markers-file tools/gui_smoke_markers.json \
  --ready-marker 'gui_server: desktop ready' --timeout 300 --linger 8
```

The DunitOS SDK, GUI protocol, shared configuration crate, system applications, desktop assets and Lua interpreter integration remain in the OS repository. Guest paths and formats, including `/system/share/dwm`, `/persist/config/dwm.toml`, `require('dwm')` and `/app/gui_server`, are unchanged. See the [desktop manual](https://github.com/DunitOS/dunit-os/blob/main/docs/architecture/desktop.md) for the public contracts.

## Source history

The Git history of `userspace/system_apps/gui_server` was extracted from DunitOS. Original source authorship and the current source tree are retained. The source remains under the project's MIT licensing; upstream components retain their own notices and licenses.

### Surface geometry and native action menus

The frame radius comes from the existing `[effects] corner_radius` token.
`round_window_content = true` applies it to the whole frame, including the
client surface, scaled windows, backdrop blur and pointer hit testing. It is
off by default; old themes keep their square-bottomed clients. Independent
`menu_corner_radius` and `widget_corner_radius` accept `0..64` pixels or
`-1` to inherit. The existing per-panel DSS `corner-radius` works independently
on a shelf, dock or menu bar. `glass_edge_alpha = 0..255` adjusts a thin inside
highlight; zero is the default. Blur samples only the layers underneath and
stays inside the surface mask. It does not expose a refractive shader.

A `commands` component opens a native menu with validated window-manager
actions. Example: `items = ["Minimize|minimize", "Workspace 2|workspace:2"]`.
It is configured inside `[components.ID]` alongside its `label` and
`kind = "commands"`, then referenced in a panel's `children`. Use Up/Down,
Enter, Escape or the pointer. App launches resolve the configured ID and use
its installed registry icon, not synthetic logos. These are shell actions,
not an application-exported menubar protocol.

`[layout] menu_full_names = true` opts into full app names in the launcher.
`[quicksettings] tiles = true` presents the native blur/widgets switches as
two tiles, plus live memory status and a shortcut to the installed Settings app.
The memory row opens System Monitor if available. Both switch presentations call
the same handlers. The popup is clamped
to its output, including when anchored near the right screen edge.


### Native window titles

The existing GUI-v1 `SET_TITLE` changes the visual titlebar label of the
authenticated connection's exact surface only. It accepts the existing
bounded UTF-8 protocol value (160 bytes); control and directional-format
characters are replaced by spaces for single-line display. An empty display
title uses the application's installed registry name (or the existing generic
Window fallback). A title is not an app identity, permission, launch target,
session key or shell policy input. The app registry retains its authority over
icons, switcher/panel labels, workspace rules and persistence.

The title remains with its surface across ordinary unmap/remap, and is cleared
when that surface is destroyed or replaced. A title-only acknowledgement
invalidates retained visual metadata independently of committed client pixels,
including the backdrop cache for glass above the titlebar.
