{
  lib,
  rustPlatform,
  buildNpmPackage,
  importNpmLock,
}:
let
  source = import ./source.nix {
    inherit lib;
    # Its tests compare the lists of Telegram commands in these.
    also = [
      ../README.md
      ../docs/ALERTS.md
    ];
  };

  # The web page, which becomes part of the program.
  web = buildNpmPackage {
    pname = "seebeck-web";
    inherit (source) version;
    src = source.web;
    npmDeps = importNpmLock { npmRoot = source.web; };
    inherit (importNpmLock) npmConfigHook;
    installPhase = "cp -r dist $out";
  };
in
rustPlatform.buildRustPackage {
  pname = "seebeck-monitor";
  inherit (source) version src;

  cargoLock.lockFile = ../Cargo.lock;
  cargoBuildFlags = [ "--package=seebeck" ];
  cargoTestFlags = [ "--package=seebeck" ];

  postPatch = ''
    mkdir web
    cp -r ${web} web/dist
  '';

  # Nixpkgs would link the system's SQLite, which on an older NixOS may miss security fixes
  # that Seebeck relies on. The one built into Seebeck is the one it is tested with.
  preBuild = "export LIBSQLITE3_SYS_USE_PKG_CONFIG=0";

  postInstall = ''
    install -Dm644 -t $out/lib/systemd/system packaging/systemd/seebeck-monitor.service
    substituteInPlace $out/lib/systemd/system/seebeck-monitor.service \
      --replace-fail /usr/bin/seebeck $out/bin/seebeck
    install -Dm644 -t $out/share/seebeck skills/seebeck/SKILL.md
    install -Dm644 -t $out/share/doc/seebeck-monitor LICENSE NOTICE THIRD-PARTY-NOTICES
  '';

  meta = source.meta // {
    description = "Web page, alerts and command line for the machines that seebeck-node reports";
    mainProgram = "seebeck";
  };
}
