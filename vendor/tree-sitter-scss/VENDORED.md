# Vendored copy of tree-sitter-scss 1.0.0

From [crates.io](https://crates.io/crates/tree-sitter-scss/1.0.0), MIT licensed,
by Amaan Qureshi. `grammar.js` and `grammar.json` are left out: the build does
not read them.

One change, in `bindings/rust/build.rs`: the published script passes
`-Wno-unused-parameter` to every compiler, and MSVC stops on it with error
D8021. It is now `flag_if_supported`, and MSVC reads the sources as UTF-8 like
the other grammars do.

Remove this directory, and the `[patch]` entry in the root `Cargo.toml`, once a
release of the crate builds on Windows.
