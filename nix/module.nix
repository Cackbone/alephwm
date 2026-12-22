# NixOS: `programs.alephwm.enable = true;` installs AlephWM and lists it at the login screen.
self:
{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.programs.alephwm;
in
{
  options.programs.alephwm = {
    enable = lib.mkEnableOption "AlephWM, a Wayland compositor where every screen is an infinite, zoomable canvas";
    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.alephwm;
      defaultText = lib.literalExpression "alephwm.packages.\${pkgs.stdenv.hostPlatform.system}.alephwm";
      description = "The AlephWM package to use.";
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ cfg.package ];
    services.displayManager.sessionPackages = [ cfg.package ];
    hardware.graphics.enable = lib.mkDefault true;
    security.polkit.enable = lib.mkDefault true;
    xdg.portal = {
      enable = lib.mkDefault true;
      extraPortals = [
        pkgs.xdg-desktop-portal-wlr
        pkgs.xdg-desktop-portal-gtk
      ];
      configPackages = [ cfg.package ];
    };
  };
}
