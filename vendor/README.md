# Patched dependencies

`softbuffer` is version 0.4.8 with one change: `src/backends/wayland/buffer.rs` uses `Argb8888` instead of `Xrgb8888`. Without it, Wayland ignores transparency, so the launcher could not dim the desktop behind it.

`iced_layershell` and `iced_sessionlock` are version 0.19.1 with one change each: `src/conversion.rs` shows the default pointer for `Interaction::Idle` instead of the waiting one. Without it, the pointer turns into a spinner over blank parts of a panel. Both are under the MIT license.
