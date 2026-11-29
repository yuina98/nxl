# The value `nixos.nxl` mounts: a function of its arguments that returns a module, which is
# what `mount import(…)(…)` takes.
{ label }: { config, lib, ... }: {
  config.examples.flake.mounted = label;
}
