# Vendored WIT

The WASI 0.2.6 packages here are copied unchanged from the `wit/deps`
directory of the `wasmtime-wasi-http` 36.0.0 crate (the WebAssembly WASI
proposals, Apache-2.0 WITH LLVM-exception): the Hono adapter of
`@bytecodealliance/jco-std` imports `wasi:http@0.2.6`. `oleaph/db.wit`
links to the world the host binds, `crates/procedures/wasm/wit/db.wit`.
