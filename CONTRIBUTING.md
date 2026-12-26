# Contributing

Keep client behavior in `src/` and Python conversions in `bindings/src/`.
Update `dzgram/_native.pyi` and `bindings/tests/` when the Python API changes.
Keep `src/api.tl`, `src/tl.rs` and the layer tests in sync. The transport and
key negotiation live in `src/wire.rs` and `src/auth.rs`.

Run in a fresh Python virtual environment with stable Rust on `PATH`:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --locked
python -m pip install .
python -I -m unittest discover -s bindings/tests
```

Use synthetic fixtures in tests. Keep Telegram credentials and session files private.
