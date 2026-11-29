# nxl

[中文](README.zh.md)

`nxl` is a modern configuration and packaging language built for the Nix ecosystem. It
compiles directly to standard Nix artifacts — separate `.nix` files and flake tree — so
everything the Nix ecosystem already offers stays available, while the verbosity of native
Nix and its reliance on boilerplate are what it sets out to remove.

## Status

**Experimental.** The author has used it for system configuration, but the project still
expects many breaking changes and functional issues.

## Examples

[`examples/`](examples) is the language tour for `nxl`, with a usage example for every
feature of the language.

## Building

With the flake:

```sh
nix shell .#nxl
nxl check .
nxl --version
```

Without the flake:

```sh
nix-build -E 'let pkgs = import <nixpkgs> {}; in pkgs.callPackage ./default.nix {}'
./result/bin/nxl check .
./result/bin/nxl --version
```

## License

This project is licensed under the [MIT License](LICENSE).
