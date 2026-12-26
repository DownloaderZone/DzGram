# Grammers layer 240 adaptation

These are the library sources from the crates.io releases of
`grammers-client`, `grammers-session`, `grammers-mtproto`, `grammers-mtsender`
and `grammers-tl-types` 0.12.0, used under the [MIT license](LICENSE-MIT).
The path dependencies keep a single set of generated types throughout the
client, including when another Cargo workspace depends on DzGram.

The TL build script reads `compiler/api/source/main_api.tl` instead of the
upstream layer 233 file. It normalizes Rust keywords and constructor namespaces
without changing wire IDs. The client and session adapters supply the new
layer's optional fields. The sender pool supports disabling key replacement
for externally managed SQLite sessions. The remaining dependencies, including
the TL parser, code generator, and crypto library, come from crates.io.
