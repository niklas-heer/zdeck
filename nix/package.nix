{
  lib,
  rustPlatform,
  versionCheckHook,
}:

let
  workspace = (lib.importTOML ../Cargo.toml).workspace.package;
  cli = (lib.importTOML ../crates/zdeck-cli/Cargo.toml).package;
in
rustPlatform.buildRustPackage {
  pname = "zdeck";
  inherit (workspace) version;

  src = lib.cleanSource ../.;

  cargoLock = {
    lockFile = ../Cargo.lock;
    outputHashes = {
      "morrow-0.3.1" = "sha256-Nw11GN0d/ca2vN9KqD+0NtOfycTAr7s4HoD/ZaYJtpQ=";
    };
  };
  cargoBuildFlags = [
    "-p"
    "zdeck-cli"
  ];

  # CI runs the full simulation and real-Zsh suites; the package build only proves the binary starts.
  doCheck = false;
  doInstallCheck = true;
  nativeInstallCheckInputs = [ versionCheckHook ];

  meta = {
    inherit (cli) description;
    homepage = workspace.repository;
    license = lib.licenses.mit;
    mainProgram = "zdeck";
    platforms = lib.platforms.unix;
  };
}
