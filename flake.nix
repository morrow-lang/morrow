{
  description = "A tiny, statically typed, deterministic, sandboxed embeddable language";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

  outputs =
    { nixpkgs, ... }:
    let
      forAllSystems = nixpkgs.lib.genAttrs [
        "aarch64-darwin"
        "x86_64-darwin"
        "aarch64-linux"
        "x86_64-linux"
      ];
    in
    {
      packages = forAllSystems (system: rec {
        morrow = nixpkgs.legacyPackages.${system}.callPackage ./nix/package.nix { };
        default = morrow;
      });

      overlays.default = final: _prev: {
        morrow = final.callPackage ./nix/package.nix { };
      };

      formatter = forAllSystems (system: nixpkgs.legacyPackages.${system}.nixfmt);
    };
}
