{
  description = "Development environment for Copperpour";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = {
    self,
    nixpkgs,
    rust-overlay,
    ...
  }: let
    supportedSystems = [
      "x86_64-linux"
      "aarch64-linux"
    ];
    forAllSystems = nixpkgs.lib.genAttrs supportedSystems;
    pkgsFor = system:
      import nixpkgs {
        inherit system;
        overlays = [(import rust-overlay)];
      };
  in {
    packages = forAllSystems (
      system: let
        pkgs = pkgsFor system;
        rustToolchain = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
        rustPlatform = pkgs.makeRustPlatform {
          cargo = rustToolchain;
          rustc = rustToolchain;
        };
        version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).workspace.package.version;
      in rec {
        copperpour = rustPlatform.buildRustPackage {
          pname = "copperpour";
          inherit version;

          src = pkgs.lib.cleanSourceWith {
            src = ./.;
            filter = path: type:
              pkgs.lib.cleanSourceFilter path type
              && !(type == "directory" && builtins.baseNameOf path == "target");
          };

          cargoLock.lockFile = ./Cargo.lock;

          nativeBuildInputs = with pkgs; [
            cmake
            protobuf
            pkg-config
          ];

          PROTOC = "${pkgs.protobuf}/bin/protoc";
          PROTOC_INCLUDE = "${pkgs.protobuf}/include";

          # Since NixOS/nixpkgs#537108, cargoSetupHook forces -sys crates onto
          # system libraries (aws-lc-sys, libsqlite3-sys, ...). Opt out of all
          # of it, so the vendored C libraries match the release builds
          # (Copperpour/Copperpour#494).
          dontCargoUseSystemLibs = true;

          cargoBuildFlags = [
            "-p"
            "copperpour"
            "--bin"
            "copperpour"
          ];

          cargoTestFlags = [
            "-p"
            "copperpour"
            "--lib"
            "--tests"
          ];

          # Protocol tests spawn the packaged server. Give that child an
          # explicit writable state directory instead of Nix's read-only
          # sandbox home.
          # The update-check tests start its HTTPS client, which needs CA
          # certificates even though a local proxy refuses its requests.
          preCheck = ''
            export COPPERPOUR_STATE_DIR="$TMPDIR/copperpour-state"
            mkdir -p "$COPPERPOUR_STATE_DIR"
            export SSL_CERT_FILE="${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt"
          '';

          meta.mainProgram = "copperpour";
        };

        default = copperpour;
      }
    );

    apps = forAllSystems (system: {
      copperpour = {
        type = "app";
        program = "${self.packages.${system}.copperpour}/bin/copperpour";
      };
      default = self.apps.${system}.copperpour;
    });

    devShells = forAllSystems (
      system: let
        pkgs = pkgsFor system;
        rustToolchain = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
        python = pkgs.python3.withPackages (pythonPackages: [pythonPackages.jsonschema]);
      in {
        default = pkgs.mkShell {
          packages = with pkgs; [
            rustToolchain
            protobuf
            cmake
            pkg-config
            file
            kicad-small
            python
            zip
          ];

          # copperpour-ipc/build.rs can discover these from PATH, but setting
          # them explicitly also makes protobuf's well-known types reliable
          # with Nix store paths.
          PROTOC = "${pkgs.protobuf}/bin/protoc";
          PROTOC_INCLUDE = "${pkgs.protobuf}/include";

          # The ignored real-KiCad integration test needs both kicad-cli and
          # the stock Device library, even on an otherwise clean machine.
          KICAD10_SYMBOL_DIR = "${pkgs.kicad.libraries.symbols}/share/kicad/symbols";
        };
      }
    );
  };
}
