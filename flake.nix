{
  description = "A flight deck for Zsh: inline Ratatui IDE interface over a persistent Zsh PTY";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

  outputs =
    { nixpkgs, ... }:
    let
      forAllSystems = nixpkgs.lib.genAttrs [
        "aarch64-darwin"
        "aarch64-linux"
        "x86_64-linux"
      ];
    in
    {
      packages = forAllSystems (system: rec {
        zdeck = nixpkgs.legacyPackages.${system}.callPackage ./nix/package.nix { };
        default = zdeck;
      });

      overlays.default = final: _prev: {
        zdeck = final.callPackage ./nix/package.nix { };
      };

      formatter = forAllSystems (system: nixpkgs.legacyPackages.${system}.nixfmt);
    };
}
