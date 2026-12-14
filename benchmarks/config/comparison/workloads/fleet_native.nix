{ base, prod, node }:
let
  evaluate = import ./fleet_lib.nix;
in
evaluate [ base prod node ]
