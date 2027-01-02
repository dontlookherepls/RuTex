{
  description = "RuTex — a GNOME-native LaTeX editor written in Rust with Relm4";

  nixConfig = {
    extra-substituters = [ "https://rutex.cachix.org" ];
    extra-trusted-public-keys = [
      "rutex.cachix.org-1:k00Wk9SkVWSnbKTSJTN5Bpru6dw1qWk/PE20kedO8V0="
    ];
  };

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    crane.url = "github:ipetkov/crane";
  };

  outputs = { self, nixpkgs, flake-utils, crane }:
    let
      rutexModule = import ./nix/module.nix { inherit self; };
      perSystem = flake-utils.lib.eachDefaultSystem (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};

        runtimeLibs = with pkgs; [
          gtk4
          libadwaita
          gtksourceview5
          libspelling
          enchant
          poppler
          glib
          cairo
          pango
          gdk-pixbuf
          graphene
          harfbuzz
          openssl
          gsettings-desktop-schemas
          hicolor-icon-theme
          adwaita-icon-theme
        ];

        spellDicts = [
          pkgs.hunspellDicts.en_US
          pkgs.hunspellDicts.it_IT
        ];
        spellDictPath = pkgs.lib.makeSearchPath "share/hunspell" spellDicts;

        texlive = pkgs.texliveMedium.withPackages (ps: with ps; [
          titlesec
          tcolorbox
          fancyhdr
          enumitem
          environ
          pgf
          pdfcol
          tikzfill
          # Common document packages kept lightweight instead of pulling texliveFull.
          needspace
          csquotes
          multirow
          comment
          cleveref
          ragged2e
          tocloft
          lastpage
          glossaries
        ]);

        xdgDataDirs = pkgs.lib.makeSearchPath "share" [
          pkgs.gsettings-desktop-schemas
          pkgs.gtk4
          pkgs.libadwaita
          pkgs.gtksourceview5
          pkgs.hicolor-icon-theme
          pkgs.adwaita-icon-theme
        ];

        craneLib = crane.mkLib pkgs;

        commonArgs = {
          pname = "rutex";
          version = "0.2.6-alpha";
          src = self;
          strictDeps = true;

          nativeBuildInputs = with pkgs; [
            pkg-config
            wrapGAppsHook4
            git
            gettext
            mold
          ];

          buildInputs = runtimeLibs;
        };

        # Compile third-party dependencies once; crane's dummy source keeps this
        # derivation hash stable across application-only source changes.
        cargoArtifacts = craneLib.buildDepsOnly commonArgs;

        rutex = craneLib.buildPackage (
          commonArgs
          // {
            inherit cargoArtifacts;

            postInstall = ''
              install -Dm644 data/org.rutex.RuTex.desktop \
                $out/share/applications/org.rutex.RuTex.desktop
              install -Dm644 data/org.rutex.RuTex.metainfo.xml \
                $out/share/metainfo/org.rutex.RuTex.metainfo.xml
              install -Dm644 data/icons/hicolor/scalable/apps/org.rutex.RuTex.svg \
                $out/share/icons/hicolor/scalable/apps/org.rutex.RuTex.svg
              install -Dm644 data/icons/hicolor/scalable/actions/rutex-git-branch-symbolic.svg \
                $out/share/icons/hicolor/scalable/actions/rutex-git-branch-symbolic.svg
              install -Dm644 data/gtksourceview-5/styles/rutex-gtk-light.xml \
                $out/share/gtksourceview-5/styles/rutex-gtk-light.xml
              install -Dm644 data/gtksourceview-5/styles/rutex-gtk-dark.xml \
                $out/share/gtksourceview-5/styles/rutex-gtk-dark.xml
              install -Dm644 data/gtksourceview-5/styles/rutex-beige.xml \
                $out/share/gtksourceview-5/styles/rutex-beige.xml
              install -Dm644 LICENSE $out/share/licenses/rutex/LICENSE
              bash scripts/build-translations.sh \
                $out/share/locale/it/LC_MESSAGES/rutex.mo
            '';

            preFixup = ''
              gappsWrapperArgs+=(
                # Prefer a TeX Live already installed by the user; fall back to
                # RuTex's bundled environment when none is available.
                --suffix PATH : ${pkgs.lib.makeBinPath [ texlive pkgs.git ]}
                --set DICPATH ${spellDictPath}
                --set RUST_BACKTRACE 1
              )
            '';

            meta = {
              description = "A GNOME-native LaTeX editor written in Rust";
              homepage = "https://github.com/dontlookherepls/RuTex";
              license = pkgs.lib.licenses.gpl3Plus;
              mainProgram = "rutex-app";
              platforms = pkgs.lib.platforms.linux;
            };
          }
        );
      in
      {
        packages.default = rutex;
        packages.rutex = rutex;
        packages.rutex-deps = cargoArtifacts;

        checks = {
          inherit rutex;
          rutex-clippy = craneLib.cargoClippy (
            commonArgs
            // {
              inherit cargoArtifacts;
              nativeBuildInputs = commonArgs.nativeBuildInputs ++ [ pkgs.clippy ];
              cargoClippyExtraArgs = "--workspace --all-targets -- --deny warnings";
            }
          );
          rutex-fmt = craneLib.cargoFmt {
            inherit (commonArgs) src;
          };
        };

        apps.default = flake-utils.lib.mkApp {
          drv = rutex;
          exePath = "/bin/rutex-app";
        };

        devShells.default = pkgs.mkShell {
          nativeBuildInputs = with pkgs; [
            rustc
            cargo
            rustfmt
            clippy
            rust-analyzer
            pkg-config
            wrapGAppsHook4
            gettext
            mold
            desktop-file-utils
            shared-mime-info
          ];

          buildInputs = runtimeLibs ++ [
            # TeX compilation & LSP
            texlive
            pkgs.texlab
          ];

          env = {
            RUST_BACKTRACE = "1";
            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath runtimeLibs;
            LOCALE_ARCHIVE = "${pkgs.glibcLocales}/lib/locale/locale-archive";
            DICPATH = spellDictPath;
          };

          shellHook = ''
            # Keep the bundled TeX Live as a fallback behind any user-installed
            # TeX distribution in PATH.
            texlive_bin="${texlive}/bin"
            filtered_path=""
            old_ifs="$IFS"
            IFS=:
            for dir in $PATH; do
              if [ "$dir" != "$texlive_bin" ]; then
                filtered_path="''${filtered_path:+$filtered_path:}$dir"
              fi
            done
            IFS="$old_ifs"
            export PATH="''${filtered_path:+$filtered_path:}$texlive_bin"
            unset texlive_bin filtered_path old_ifs dir

            # Populate XDG_DATA_DIRS with GTK/Adwaita/GSettings schemas and the
            # in-tree app icon for `cargo run`.
            for p in ${pkgs.gsettings-desktop-schemas}/share/gsettings-schemas/* \
                     ${pkgs.gtk4}/share/gsettings-schemas/* \
                     ${pkgs.libadwaita}/share/gsettings-schemas/* \
                     ${pkgs.gtksourceview5}/share/gsettings-schemas/*; do
              if [ -d "$p" ]; then
                export XDG_DATA_DIRS="$p:''${XDG_DATA_DIRS:-/run/current-system/sw/share:/usr/local/share:/usr/share}"
              fi
            done
            export XDG_DATA_DIRS="${self}/data:${xdgDataDirs}:''${XDG_DATA_DIRS}"
            echo "RuTex dev shell ready (rustc $(rustc --version | cut -d' ' -f2))"
          '';
        };
      });
    in
    perSystem // {
      nixosModules = {
        rutex = rutexModule;
        default = rutexModule;
      };
    };
}
