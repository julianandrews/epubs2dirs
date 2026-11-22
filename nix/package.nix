{
  lib,
  pkg-config,
  rustPlatform,
}:

let
  version = (lib.importTOML ../Cargo.toml).package.version;
  src = builtins.path {
    path = ../.;
    name = "epubs2dirs-source";
    filter =
      path: _type:
      let
        base = builtins.baseNameOf path;
      in
      !(builtins.elem base [
        ".git"
        "target"
        "result"
        ".direnv"
      ]);
  };
in
rustPlatform.buildRustPackage {
  pname = "epubs2dirs";
  inherit version src;

  cargoLock.lockFile = "${src}/Cargo.lock";

  nativeBuildInputs = [ pkg-config ];

  doCheck = true;

  meta = with lib; {
    description = "Create author-oriented symlink views of an EPUB, PDF, and DJVU library for dir2opds";
    license = with licenses; [
      mit
      asl20
    ];
    mainProgram = "epubs2dirs";
    platforms = platforms.unix;
  };
}
