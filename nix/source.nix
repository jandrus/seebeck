# The files both packages are built from. A change to a picture rebuilds nothing.
{
  lib,
  also ? [ ],
}:
let
  inherit (lib) fileset;
in
{
  version = (lib.importTOML ../Cargo.toml).workspace.package.version;

  src = fileset.toSource {
    root = ../.;
    fileset = fileset.unions (
      [
        ../Cargo.toml
        ../Cargo.lock
        ../crates
        ../packaging
        ../skills
        ../LICENSE
        ../NOTICE
        ../THIRD-PARTY-NOTICES
      ]
      ++ also
    );
  };

  web = fileset.toSource {
    root = ../web;
    fileset = fileset.difference ../web (
      fileset.unions [
        (fileset.maybeMissing ../web/dist)
        (fileset.maybeMissing ../web/node_modules)
      ]
    );
  };

  meta = {
    homepage = "https://github.com/jandrus/seebeck";
    license = lib.licenses.agpl3Only;
    platforms = [
      "x86_64-linux"
      "aarch64-linux"
    ];
  };
}
