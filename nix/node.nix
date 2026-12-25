{
  lib,
  rustPlatform,
  addDriverRunpath,
  hwdata,
}:
let
  source = import ./source.nix { inherit lib; };
in
rustPlatform.buildRustPackage {
  pname = "seebeck-node";
  inherit (source) version src;

  cargoLock.lockFile = ../Cargo.lock;
  cargoBuildFlags = [ "--package=seebeck-node" ];
  cargoTestFlags = [ "--package=seebeck-node" ];

  # The names of AMD GPUs.
  postPatch = ''
    substituteInPlace crates/node/src/collector/pci_ids.rs \
      --replace-fail /usr/share/hwdata/pci.ids ${hwdata}/share/hwdata/pci.ids
  '';

  postInstall = ''
    install -Dm644 -t $out/lib/systemd/system packaging/systemd/seebeck-node.service
    substituteInPlace $out/lib/systemd/system/seebeck-node.service \
      --replace-fail /usr/bin/seebeck-node $out/bin/seebeck-node
    install -Dm644 -t $out/share/doc/seebeck-node LICENSE NOTICE THIRD-PARTY-NOTICES
  '';

  # NVIDIA's library is looked for at run time, in the place where NixOS puts it.
  postFixup = ''
    patchelf --add-rpath ${addDriverRunpath.driverLink}/lib $out/bin/seebeck-node
  '';

  meta = source.meta // {
    description = "Read-only service that reports the temperatures, load and disks of a machine";
    mainProgram = "seebeck-node";
  };
}
