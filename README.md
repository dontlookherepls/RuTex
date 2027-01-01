# RuTex

A GNOME-native LaTeX editor written in Rust with Relm4, GTK4, libadwaita and Poppler.

## NixOS and Nix

Run it from the flake. Nix asks whether to use RuTex's binary cache; without it, the first run builds the app from source:

```sh
nix run github:dontlookherepls/RuTex
```

On NixOS, add the flake as an input and enable RuTex:

```nix
# flake.nix
inputs.rutex.url = "github:dontlookherepls/RuTex";
```

```nix
# configuration.nix
{ inputs, ... }: {
  imports = [ inputs.rutex.nixosModules.default ];
  programs.rutex.enable = true;

  # Optional: download the built package instead of compiling it.
  nix.settings = {
    substituters = [ "https://rutex.cachix.org" ];
    trusted-public-keys = [ "rutex.cachix.org-1:k00Wk9SkVWSnbKTSJTN5Bpru6dw1qWk/PE20kedO8V0=" ];
  };
}
```

Pass `inputs` to `configuration.nix` via `specialArgs` (or list `inputs.rutex.nixosModules.default` directly in your NixOS module list). `programs.rutex.package` can be overridden if you want to use a different package.

On other systems, enable the cache with Cachix:

```sh
cachix use rutex
```

Or, if Cachix isn't installed:

```sh
nix run nixpkgs#cachix -- use rutex
```

The flake also configures the cache automatically; pass `--accept-flake-config` if Nix doesn't ask to trust it.

`nix flake update` and a rebuild install new versions.

## Features

- LaTeX editor with syntax highlighting, smooth cursor, selection toolbar with multi-action formatting and clickable diagnostics.
- In-document search (`Ctrl+F`) with incremental highlighting, match navigation and debounced chunked scanning.
- PDF preview rendered off the UI thread, with synced scroll position and SyncTeX forward/inverse search.
- Cancellable `latexmk` builds in isolated temporary directories.
- Automatic saving with durable atomic writes (fsync) and per-document crash-recovery snapshots.
- Persistent settings, last session/file/folder, window size and recent files.
- Opens `.tex` documents from the file manager or command line, including while the app is already running.
- Git source control with cancellable operations, safer credential handling, selective file commit/push confirmation, and translated error guidance.
- Italian translation via gettext (`po/it.po`) with an up-to-date catalog check in CI.

## Development

```sh
nix develop
cargo run --release
```

The flake configures the public `rutex.cachix.org` binary cache. If your Nix
installation does not trust flake-provided `nixConfig`, accept it explicitly or
register the cache:

```sh
nix develop --accept-flake-config
# or
cachix use rutex
```

CI pushes successful `rutex` builds and the reusable `rutex-deps` dependency
artifacts to Cachix using the `CACHIX_AUTH_TOKEN` secret; use a Cachix token
scoped only to the `rutex` cache. The package is built with `crane` so
dependency compilation is cached separately from application source changes.

For fast iteration use `cargo check -p rutex-app` or
`cargo clippy -p rutex-app --bin rutex-app`; reserve `--release` builds for
benchmarks and final verification. The dev profile uses line-table debug info
and the `mold` linker.

Useful checks:

```sh
cargo fmt --all --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked --all-targets
./scripts/check-i18n.sh
./scripts/check-idle-cpu.sh
./scripts/update-translations.sh
cargo run --release --example animation_bench
./scripts/check-animation-frame-time.sh
cargo run --release --example dialog_bench -- --overlay
```

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
