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
