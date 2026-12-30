# RuTex

A GNOME-native LaTeX editor written in Rust with Relm4, GTK4, libadwaita and Poppler.

## Nix flake

Run directly from GitHub:

```sh
nix run --accept-flake-config github:dontlookherepls/RuTex
```

Build and run the built package:

```sh
nix build --accept-flake-config github:dontlookherepls/RuTex
./result/bin/rutex-app
```

Install it into your Nix profile:

```sh
nix profile install --accept-flake-config github:dontlookherepls/RuTex
```

Or enter the development shell:

```sh
nix develop
cargo run
```

## Binary cache (Cachix)

Prebuilt packages are published to the public [rutex.cachix.org](https://rutex.cachix.org) cache. The flake already configures this substituter and its public key; passing `--accept-flake-config` tells Nix to trust the flake's cache settings so it downloads the prebuilt package instead of compiling locally.

To enable the cache for all Nix commands instead, run:

```sh
nix run nixpkgs#cachix -- use rutex
```

After that you can omit `--accept-flake-config` when running the flake.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
