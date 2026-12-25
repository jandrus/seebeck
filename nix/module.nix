# NixOS services for the node and the monitor. Works with and without flakes.
{
  config,
  lib,
  pkgs,
  ...
}:
let
  inherit (lib) mkIf mkOption types;
  toml = pkgs.formats.toml { };
  node = config.services.seebeck-node;
  monitor = config.services.seebeck-monitor;

  portOf = bind: lib.toInt (lib.last (lib.splitString ":" bind));

  options = file: bind: settings: {
    enable = lib.mkEnableOption "the Seebeck ${file}";
    package = mkOption {
      type = types.package;
      default = pkgs.callPackage ./${file}.nix { };
      defaultText = lib.literalMD "the package from the same source code as this module";
      description = "The package with the program and its service.";
    };
    openFirewall = mkOption {
      type = types.bool;
      default = false;
      description = "Whether other machines can reach the port in `settings.bind`.";
    };
    settings = mkOption {
      default = { };
      description = "The contents of `/etc/seebeck/${file}.toml`.";
      type = types.submodule {
        freeformType = toml.type;
        options = settings // {
          bind = mkOption {
            type = types.str;
            default = bind;
            description = "Address and port to listen on.";
          };
        };
      };
    };
  };

  # The packages bring the service files, so every distribution runs the same ones.
  service = name: file: cfg: {
    environment.systemPackages = [ cfg.package ];
    environment.etc."seebeck/${file}.toml".source = toml.generate "${file}.toml" cfg.settings;
    systemd.packages = [ cfg.package ];
    systemd.services.${name} = {
      wantedBy = [ "multi-user.target" ];
      restartTriggers = [ config.environment.etc."seebeck/${file}.toml".source ];
    };
    networking.firewall.allowedTCPPorts = mkIf cfg.openFirewall [ (portOf cfg.settings.bind) ];
  };
in
{
  options.services = {
    seebeck-node = options "node" "0.0.0.0:9110" {
      allow_from = mkOption {
        type = types.listOf types.str;
        default = [ ];
        example = [ "10.0.1.5" ];
        description = ''
          Addresses or networks that may read this node, besides the machine itself.
          Empty means everyone who can reach the port.
        '';
      };
    };
    seebeck-monitor = options "monitor" "0.0.0.0:8080" { };
  };

  config = lib.mkMerge [
    (mkIf node.enable (service "seebeck-node" "node" node))
    (mkIf node.enable {
      users.users.seebeck-node = {
        isSystemUser = true;
        group = "seebeck-node";
        description = "Seebeck node";
      };
      users.groups.seebeck-node = { };
    })
    (mkIf monitor.enable (service "seebeck-monitor" "monitor" monitor))
    (mkIf monitor.enable {
      # Members of this group can use the `seebeck` command without sudo.
      users.groups.seebeck = { };
      users.users.seebeck = {
        isSystemUser = true;
        group = "seebeck";
        description = "Seebeck monitor";
        home = "/var/lib/seebeck";
      };
    })
  ];
}
