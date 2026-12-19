{
  description = "t3-signal development environment";

  # okfq is not in nixpkgs; it comes from its own flake (pinned to a release tag). Its release binary cache is
  # declared here so that `nix develop` substitutes the prebuilt closure instead of building it from source.
  nixConfig = {
    extra-substituters = [ "https://github.com/sonesuke/okfq/releases/download/cache/" ];
    extra-trusted-public-keys = [ "okfq-1:CIOttg5xfrFK9KdYg2nTh6Ag/wpZuNwZkq2kVxBNvmg=" ];
  };

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    okfq.url = "github:sonesuke/okfq/v0.1.0";
  };

  outputs =
    { nixpkgs, okfq, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAllSystems (pkgs: {
        default = pkgs.rustPlatform.buildRustPackage {
          pname = "t3-signal";
          version = (builtins.fromTOML (builtins.readFile ./crates/t3-signal-cli/Cargo.toml)).package.version;
          src = pkgs.lib.fileset.toSource {
            root = ./.;
            fileset = pkgs.lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./crates
            ];
          };
          cargoLock.lockFile = ./Cargo.lock;
          cargoBuildFlags = [
            "-p"
            "t3-signal-cli"
          ];
          # Run the pure tests here. The full suite needs loopback ports in the CI shell.
          cargoTestFlags = [
            "-p"
            "t3-signal-core"
          ];
          meta.mainProgram = "t3-signal";
        };
      });

      devShells = forAllSystems (
        pkgs:
        let
          ciPackages = with pkgs; [
            opentofu
            tflint
            nixfmt
            statix
            deadnix
            actionlint
            rustc
            cargo
            clippy
            rustfmt
          ];
          shellPackages = ciPackages ++ [ okfq.packages.${pkgs.stdenv.hostPlatform.system}.okfq ];
        in
        {
          ci = pkgs.mkShell {
            packages = shellPackages;
          };

          default = pkgs.mkShell {
            packages = shellPackages;
          };
        }
      );

      formatter = forAllSystems (pkgs: pkgs.nixfmt-tree);
    };
}
