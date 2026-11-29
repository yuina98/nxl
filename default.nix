{
  cargo,
  curl,
  git,
  lib,
  makeBinaryWrapper,
  pkgs,
  rustPlatform,
  rustc,
  stdenv
}: let
  Sys = pkgs;
  pname = "nxl";
  version = manifest.workspace.package.version;
  manifest = builtins.fromTOML (builtins.readFile ./Cargo.toml);
in
rustPlatform.buildRustPackage {
    src = ./.;
    cargoLock = { lockFile = ./Cargo.lock; };
    cargoBuildFlags = [ ];
    buildFeatures = [ ];
    nativeBuildInputs = [ makeBinaryWrapper ];
    postFixup =
      ''
        for program in $out/bin/*; do
          [ -e "$program" ] || continue
          set +u
          wrapProgram "$program" --prefix PATH : ${lib.makeBinPath [ git curl ]}
        done
      '';
    meta = {
      description =
        "Compile NXL declarations of options, modules and packages into Nix modules";
      license = lib.licenses.mit;
      mainProgram = "nxl";
      platforms = lib.platforms.unix;
    };
    passthru = {
      tests = {
        rust = let
          pname = "nxl-rust";
        in
        stdenv.mkDerivation {
            src = ./.;
            nativeBuildInputs = [ cargo rustc git rustPlatform.cargoSetupHook ];
            cargoDeps =
              rustPlatform.importCargoLock { lockFile = ./Cargo.lock; };
            CARGO_HOME = "$TMPDIR/cargo";
            buildPhase =
              ''
                set -eo pipefail
                runHook preBuild
                export HOME=$TMPDIR
                cargo test --workspace --offline
                runHook postBuild
              '';
            installPhase =
              ''
                set -eo pipefail
                runHook preInstall
                touch $out
                runHook postInstall
              '';
            name = pname;
          };
      };
    };
    inherit pname version;
  }
