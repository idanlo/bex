# Precompiled GPUI Direct3D 11 shaders

`d3d11-04db7d470236/` holds the compiled shader objects (`.cso`) that GPUI's Direct3D renderer embeds.
They come unmodified from the GPUI project's own release
`shaders-d3d11-04db7d470236` (https://github.com/zed-industries/gpui/releases), built from
`crates/gpui_renderer_d3d11/src/shaders.hlsl` at the GPUI commit pinned in the workspace `Cargo.toml`.
GPUI is licensed under Apache-2.0.

Why they are here: the shader compiler (`fxc.exe`) only runs on Windows, and Bex is cross-compiled on
macOS. `.cargo/config.toml` points `GPUI_SHADERS_DIR` at this folder, and GPUI's build script checks
`shaders.sha256` against its HLSL source, so a stale folder fails the build instead of shipping the
wrong shaders.

When the pinned GPUI commit changes: if the build fails with "Precompiled D3D11 shaders ... are stale",
download the release the message names, replace this folder, and update the path in `.cargo/config.toml`.
