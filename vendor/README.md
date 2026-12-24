# Patched dependencies

`softbuffer` is version 0.4.8 with one change: `src/backends/wayland/buffer.rs` uses `Argb8888` instead of `Xrgb8888`. Without it, Wayland ignores transparency, so the launcher could not dim the desktop behind it.
