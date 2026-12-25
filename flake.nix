{
  description = "Seebeck shows the temperatures, load and disks of your Linux machines on one page";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.11";

  outputs =
    { self, nixpkgs }:
    let
      each = nixpkgs.lib.genAttrs [
        "x86_64-linux"
        "aarch64-linux"
      ];
      pkgs = each (system: nixpkgs.legacyPackages.${system});
    in
    {
      packages = each (system: {
        seebeck-node = pkgs.${system}.callPackage ./nix/node.nix { };
        seebeck-monitor = pkgs.${system}.callPackage ./nix/monitor.nix { };
        default = self.packages.${system}.seebeck-node;
      });

      # Both services. Each is off until `services.seebeck-node.enable` or
      # `services.seebeck-monitor.enable` turns it on.
      nixosModules.default = ./nix/module.nix;

      # Three virtual machines, with the services installed by the module.
      checks = each (system: {
        services = pkgs.${system}.testers.runNixOSTest ./nix/test.nix;
      });

      formatter = each (system: pkgs.${system}.nixfmt-tree);
    };
}
