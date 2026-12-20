{
  lib,
  rustPlatform,
  versionCheckHook,
}:

let
  workspace = (lib.importTOML ../Cargo.toml).workspace.package;
  cli = (lib.importTOML ../crates/morrow-cli/Cargo.toml).package;
in
rustPlatform.buildRustPackage {
  pname = "morrow";
  inherit (workspace) version;

  src = lib.cleanSource ../.;

  cargoLock = {
    lockFile = ../Cargo.lock;
  };

  cargoBuildFlags = [
    "-p"
    "morrow-lang-cli"
    "-p"
    "morrow-ffi"
    "--features"
    "morrow-ffi/config"
  ];

  postInstall = ''
    install -Dm644 c/include/morrow.h "$out/include/morrow.h"
    install -Dm644 cpp/include/morrow.hpp "$out/include/morrow.hpp"
    install -d "$out/share/morrow/std"
    install -Dm644 crates/morrow-std/std/*.mr "$out/share/morrow/std/"
    install -d "$out/lib"
    find target -maxdepth 3 -path '*/release/libmorrow_ffi.*' \( -name '*.a' -o -name '*.so' -o -name '*.dylib' \) -exec install -m644 {} "$out/lib/" \;
  '';

  # CI runs the full conformance, FFI, and DST suites; the Nix build verifies startup and version.
  doCheck = false;
  doInstallCheck = true;
  nativeInstallCheckInputs = [ versionCheckHook ];

  meta = {
    inherit (cli) description;
    homepage = "https://morrow-lang.org";
    license = lib.licenses.mit;
    mainProgram = "morrow";
    platforms = lib.platforms.unix;
  };
}
