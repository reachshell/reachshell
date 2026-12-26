---
status: accepted
---
# Rust with an egui GUI

The host person must be able to double-click one file and get a window, on Windows, macOS and Linux, with nothing installed beforehand. We use Rust with `egui`/`eframe` compiled into the host app, with no runtime to install. Go was the first recommendation (first-party SSH library, far fewer third-party packages, trivial cross-compilation), but Go GUI toolkits need C bindings, which removes that advantage once a GUI is required. `russh` covers both SSH roles and the hybrid post-quantum key exchange.

## Considered options

- **Go**, with a web-view or cgo GUI. Rejected once the GUI became a requirement.
- **Tauri** (Rust with a system web view). Rejected: depends on WebView2 / WebKitGTK being present, which breaks "nothing to install".

## Consequences

- The dependency tree is large. Each crate is code every user trusts, so the dependency policy in `docs/engineering/rust-guidelines.md` is a security control, not a style preference.
- The GUI looks the same on every platform rather than native.
- `russh` and its `ml-kem` dependency are community-maintained; their audit status is tracked in the threat model.
