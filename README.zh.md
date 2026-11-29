# nxl - 中文

[English](README.md)

`nxl` 是一门专为 Nix 生态设计的现代配置与打包语言，它通过直接编译为标准的 Nix 产物（单独 .nix 文件与 flake 树），在保留 Nix 原有生态能力的基础上，尝试解决原生 Nix 语言写法较为繁琐，以及过度依赖于样板代码的问题。

## 当前状态

**实验性** 作者已将其用于系统配置，但是本项目仍预计存在大量不兼容改动，和功能问题。

## 示例

[`examples/`](examples) 是 `nxl` 的语言导览，带有全部语言功能的用法示例。

## 构建

用 flake：

```sh
nix shell .#nxl
nxl check .
nxl --version
```

非 flake：

```sh
nix-build -E 'let pkgs = import <nixpkgs> {}; in pkgs.callPackage ./default.nix {}'
./result/bin/nxl check .
./result/bin/nxl --version
```

## 许可证

本项目采用 [MIT 许可协议](LICENSE) 授权。
