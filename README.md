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

## Development

```sh
nix develop
cargo run
```

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
