{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.programs.rutex;
in
{
  options.programs.rutex = {
    enable = lib.mkEnableOption "RuTex, a GNOME-native LaTeX editor";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      defaultText = lib.literalExpression "rutex.packages.${pkgs.stdenv.hostPlatform.system}.default";
      description = "The RuTex package to install.";
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ cfg.package ];
  };
}
