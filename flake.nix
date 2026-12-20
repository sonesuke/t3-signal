{
  description = "t3-signal development environment";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    okfq.url = "github:sonesuke/okfq/nixpkgs";
  };

  outputs =
    { nixpkgs, okfq, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];
      forAllSystems =
        f:
        nixpkgs.lib.genAttrs systems (
          system:
          f (
            import nixpkgs {
              inherit system;
              overlays = [ okfq.overlays.default ];
            }
          )
        );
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
          shellPackages = with pkgs; [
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
            # Named through pkgs: the okfq flake input shadows the attribute of `with pkgs`.
            pkgs.okfq
          ];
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
