# A module written by hand, which `import nix` mounts as it stands. Every other module in
# these examples is a `.nxl` file the compiler turns into one.
{ lib, ... }: {
  options.examples.flake.handwritten.enable = lib.mkEnableOption "a hand-written module";
}
