# Contributing

Keep client behavior in `src/` and Python conversions in `bindings/src/`.
The Rust crates are workspace-only while `num-prime` is patched locally.
Keep `publish = false` on both manifests until a tested registry dependency
is available. Verify Python distribution contents with `tools/check_artifacts.py`.
Update `dzgram/_native.pyi` and `bindings/tests/` when the Python API changes.
Keep `src/api.tl`, `src/tl.rs` and the layer tests in sync. The transport and
key negotiation live in `src/wire.rs` and `src/auth.rs`.

Run `python tools/sync_schema.py` for the offline schema check. To regenerate
`src/api.tl`, run `python tools/sync_schema.py --update`. It checks the
layer-specific Telegram TL against the JSON schema and the pinned digest
before writing. For a layer change, review the upstream changes and digest,
then update the pin, adapters, version, tests and documentation together.

Run in a fresh Python virtual environment with stable Rust on `PATH`:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --locked
python tools/generate_docs.py
python tools/generate_docs.py --check
cargo doc --locked --no-deps -p dzgram
python -m pip install .
python -I -m unittest discover -s bindings/tests
```

Commit `docs/python.md` alongside changes to the stub. CI checks the generated
reference and builds the Rust HTML docs as the `dzgram-rustdoc` artifact.
Open `target/doc/dzgram/index.html` to preview them locally.

Use synthetic fixtures in tests. Keep Telegram credentials and session files private.
