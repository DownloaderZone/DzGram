# Vendored dependency

`num-prime-0.7.0` is the library, Rust examples, manifests, README and license
files from the crates.io archive (SHA-256
`6de1394909173a98f21f28406f9d82f0e11d87be4bf36473364f37a5bd100741`).
The only edits are in the normalized `Cargo.toml`: the `lru` dependency
requires `0.18.2` instead of `0.16.3` to address RUSTSEC-2026-0253,
and packaging excludes the reserved filename `Cargo.toml.orig`.
Keep `Cargo.toml.orig` unchanged for comparison. Return to the registry
dependency when an upstream release permits a fixed `lru`.
