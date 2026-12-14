{ base, prod, node }:
let
  evaluate = import ./fleet_lib.nix;
  readLayer = p: builtins.fromJSON (builtins.readFile p);
in
evaluate [ (readLayer base) (readLayer prod) (readLayer node) ]
