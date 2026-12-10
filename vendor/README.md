# gpui_platform_apple (patched)

A copy of [`gpui_platform_apple` 0.3.0](https://crates.io/crates/gpui_platform_apple) from the
[GPUI](https://github.com/zed-industries/gpui) project, Apache-2.0 (see `LICENSE-APACHE`).

Two changes in `build.rs`, so the crate builds when cross-compiling from Linux:

- It checks `CARGO_CFG_TARGET_OS` instead of `cfg!(target_os)`, which is the host's OS in a
  build script, and the cbindgen/serde_json build dependencies are no longer macOS-only.
- `GPUI_CRATE_DIR` can point at gpui's sources instead of running `cargo metadata`.

With the `runtime_shaders` feature (which we enable) the Metal shaders are compiled when the app
starts, so no Xcode is needed to build. On a Mac the patch makes no difference.
