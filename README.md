# torcular-web

Torcular's wasm/browser adapter and JavaScript SDK.  The Rust crate is the
`wasm-bindgen` boundary; `sdk/` carries the TypeScript declarations and package
metadata, and `examples/` holds the minimal demo, the continuous-scroll viewer,
the loader and the worker.

The workspace builds this crate for `wasm32-unknown-unknown` with `+simd128`
(see the root `.cargo/config.toml`): tiny-skia's blend pipeline and the image
decoders only instantiate their vector kernels when the target feature is on.
Raster output can differ by one 8-bit step on antialiased edges; layout and
text extraction are unchanged.

Performance baseline: `tools/bench-wasm.sh file.pdf [...]` builds the Node
bindings and times open/render/text/search/thumbnail against the real wasm
module (see `docs/notes/wasm-performance.md`).

Licensed under MIT OR Apache-2.0.
