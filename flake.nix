{
  description =
    "Compile NXL declarations of options, modules and packages into Nix modules";
  inputs = { nixpkgs = { url = "github:nixos/nixpkgs/nixos-26.11"; }; };
  outputs = inputs: let
    self = {
      "examples/file/module-bare" = { ... }: {
        _file = "examples/file/module-bare.nxl:3";
        config = { examples = { heads = { bare = { enable = true; }; }; }; };
      };
      "examples/file/module-implements" = { ... }: {
        _file = "examples/file/module-implements.nxl:13";
        config = { run = name: null; };
      };
      "examples/file/module-placed" = { config, lib, ... }: let
        cfg = config.examples.heads.placed;
      in
      {
        _file = "examples/file/module-placed.nxl:3";
        options = {
          examples = {
            heads = {
              placed = {
                enable =
                  lib.mkOption {
                      type = lib.types.bool;
                      default = false;
                      description =
                        "Whether the placed module is on. This doc comment is the option's `description`.";
                    };
              };
            };
          };
        };
        config =
          lib.mkIf
            cfg.enable {
              examples = { heads = { placed = { label = "placed"; }; }; };
            };
      };
      "examples/file/module-root" = { lib, ... }: {
        _file = "examples/file/module-root.nxl:3";
        options = {
          examples = {
            heads = {
              root = {
                enable =
                  lib.mkOption { type = lib.types.bool; default = false; };
              };
            };
          };
        };
        config = { examples = { heads = { root = { enable = true; }; }; }; };
      };
      "examples/file/module-template" = { config, lib, ... }: let
        cfg = config;
      in
      {
        _file = "examples/file/module-template.nxl:17";
        options = {
          name = lib.mkOption { type = lib.types.str; default = "world"; };
        };
        config = {
          examples = {
            heads = { template = { message = "hello, ${cfg.name}"; }; };
          };
          name = "nxl";
        };
      };
      "examples/flake/home-module" = { lib, ... }: {
        _file = "examples/flake/home-module.nxl:3";
        options = {
          examples = {
            flake = {
              homeModule = {
                label =
                  lib.mkOption {
                      type = lib.types.str;
                      default = "alice";
                      description = "The name the home is shown under.";
                    };
              };
            };
          };
        };
        config = {
          examples = { flake = { homeModule = { label = "alice"; }; }; };
        };
      };
      "examples/module/adapter" = { config, lib, ... }: let
        cfg = config.examples.module.adapter;
      in
      {
        _file = "examples/module/adapter.nxl:26";
        options = {
          examples = {
            module = {
              adapter = {
                port = lib.mkOption { type = lib.types.port; default = 3002; };
              };
            };
          };
        };
        config = {
          examples = { module = { adapter = { port = 3002; }; }; };
          networking = { firewall = { allowedTCPPorts = [ cfg.port ]; }; };
          systemd = {
            services = {
              demo = { script = "demo serve --port ${toString cfg.port}"; };
            };
          };
        };
      };
      "examples/module/block-statement" = { ... }: let
        label = "written from a block";
      in
      {
        _file = "examples/module/block-statement.nxl:3";
        config = { examples = { module = { block = { label = label; }; }; }; };
      };
      "examples/module/emit-dynamic" = { config, lib, ... }: let
        arch = "x86_64-linux";
        __loop1 = "x86_64-linux";
        __loop2 = "aarch64-linux";
      in
      {
        _file = "examples/module/emit-dynamic.nxl:3";
        options = {
          examples = {
            module = {
              emit-dynamic = {
                known = lib.mkOption { type = lib.types.attrs; default = { }; };
              };
            };
          };
        };
        config = {
          examples = {
            module = {
              emit-dynamic = {
                computed = { ${config.networking.hostName} = true; };
                known = { x86_64-linux = true; };
                packages = { aarch64-linux = true; x86_64-linux = true; };
              };
            };
          };
        };
      };
      "examples/module/emit-forms" = { lib, ... }: {
        _file = "examples/module/emit-forms.nxl:3";
        options = {
          examples = {
            module = {
              emit = {
                enable =
                  lib.mkOption { type = lib.types.bool; default = false; };
                ports =
                  lib.mkOption {
                      type = lib.types.listOf lib.types.port;
                      default = [ ];
                    };
                settings =
                  lib.mkOption {
                      type =
                        lib.types.submodule {
                            options = {
                              label =
                                lib.mkOption {
                                    type = lib.types.str;
                                    default = "y";
                                  };
                              name =
                                lib.mkOption {
                                    type = lib.types.str;
                                    default = "x";
                                  };
                            };
                          };
                    };
              };
            };
          };
        };
        config = {
          examples = {
            module = {
              emit = {
                enable = true;
                extra = 1;
                forced = lib.mkForce "forced";
                ports = [ 3002 ];
                settings = { name = "demo"; };
                spread = true;
                yielded = "written";
              };
            };
          };
        };
      };
      "examples/module/emit-order" = { lib, ... }: {
        _file = "examples/module/emit-order.nxl:5";
        options = {
          examples = {
            module = {
              order = {
                units =
                  lib.mkOption {
                      type = lib.types.listOf lib.types.str;
                      default = [ ];
                    };
              };
            };
          };
        };
        config = {
          examples = {
            module = {
              order = {
                units = [
                  "early.service"
                  "network.target"
                  "postgresql.service"
                  "demo.service"
                ];
              };
            };
          };
        };
      };
      "examples/module/emit-paths" = { lib, ... }: {
        _file = "examples/module/emit-paths.nxl:3";
        options = {
          examples = {
            module = {
              emit-paths = {
                enable =
                  lib.mkOption { type = lib.types.bool; default = false; };
              };
            };
          };
        };
        config = {
          examples = {
            module = {
              emit-paths = {
                alsoHere = "the same place, written out";
                enable = true;
              };
            };
          };
          networking = { hostName = "host1"; };
          services = { demo = { enable = false; }; };
        };
      };
      "examples/module/emit-root" = { lib, ... }: {
        _file = "examples/module/emit-root.nxl:4";
        options = {
          examples = {
            module = {
              root = {
                enable =
                  lib.mkOption { type = lib.types.bool; default = false; };
              };
            };
          };
        };
        config = {
          enable = false;
          examples = { module = { root = { enable = true; }; }; };
        };
      };
      "examples/module/for" = { lib, ... }: let
        __loop0 = 3002;
        __loop1 = 3003;
      in
      {
        _file = "examples/module/for.nxl:3";
        options = {
          examples = {
            module = {
              for = {
                ports =
                  lib.mkOption {
                      type = lib.types.listOf lib.types.port;
                      default = [ ];
                    };
              };
            };
          };
        };
        config = {
          examples = { module = { for = { ports = [ __loop0 __loop1 ]; }; }; };
        };
      };
      "examples/module/if" = { config, lib, ... }: let
        cfg = config.examples.module."if";
      in
      {
        _file = "examples/module/if.nxl:4";
        options = {
          examples = {
            module = {
              "if" = {
                enable =
                  lib.mkOption { type = lib.types.bool; default = false; };
              };
            };
          };
        };
        config =
          lib.mkMerge
            [
              {
                examples = {
                  module = { "if" = { kept = "the constant branch"; }; };
                };
              }
              (lib.mkIf
                (!cfg.enable) {
                  examples = { module = { "if" = { state = "off"; }; }; };
                })
              (lib.mkIf
                cfg.enable {
                  examples = {
                    module = {
                      "if" = {
                        onlyWhenEnabled = "no branch stands for the other case";
                        state = "on";
                      };
                    };
                  };
                })
            ];
      };
      "examples/module/imports/base" = { ... }: {
        _file = "examples/module/imports/base.nxl:2";
        config = { examples = { module = { imports = { base = true; }; }; }; };
      };
      "examples/module/imports/extra" = { ... }: {
        _file = "examples/module/imports/extra.nxl:2";
        config = { examples = { module = { imports = { extra = true; }; }; }; };
      };
      "examples/module/imports/mounted/a" = { ... }: {
        _file = "examples/module/imports/mounted/a.nxl:3";
        config = {
          examples = { module = { imports = { mounted = { a = true; }; }; }; };
        };
      };
      "examples/module/imports/mounted/b" = { ... }: {
        _file = "examples/module/imports/mounted/b.nxl:2";
        config = {
          examples = { module = { imports = { mounted = { b = true; }; }; }; };
        };
      };
      "examples/module/imports/single" = { ... }: {
        _file = "examples/module/imports/single.nxl:2";
        config = { examples = { module = { imports = { single = true; }; }; }; };
      };
      "examples/module/imports" = { ... }: {
        _file = "examples/module/imports.nxl:3";
        imports = [
          self."examples/module/imports/base"
          self."examples/module/imports/extra"
          self."examples/module/imports/single"
          self."examples/module/imports/mounted/a"
          self."examples/module/imports/mounted/b"
        ];
        config = { };
      };
      "examples/module/module-assert" = { config, lib, ... }: let
        cfg = config.examples.module.module-assert;
      in
      {
        _file = "examples/module/module-assert.nxl:3";
        options = {
          examples = {
            module = {
              module-assert = {
                port = lib.mkOption { type = lib.types.port; default = 3002; };
              };
            };
          };
        };
        config = {
          assertions = [
            {
              assertion = cfg.port > 1024;
              message =
                "a low port needs a privilege this module does not have";
            }
          ];
        };
      };
      "examples/module/option-assert" = { lib, ... }: {
        _file = "examples/module/option-assert.nxl:3";
        options = {
          examples = {
            module = {
              option-assert = {
                dataDir =
                  lib.mkOption {
                      type = lib.types.path;
                      default = "/var/lib/example";
                      description = "Where the state lives.";
                      apply = self: if
                      let
                        __contract = lib.hasPrefix "/var/lib/" self;
                      in
                      if
                      builtins.isBool __contract
                      then
                      __contract
                      else
                      throw "nxl: the value does not have the shape Bool"
                      then
                      self
                      else
                      throw
                        "the state directory must live under /var/lib so systemd can own it";
                    };
                port =
                  lib.mkOption {
                      type = lib.types.port;
                      default = 3002;
                      description = "The listener's port.";
                      apply = self: if
                      self > 1024
                      then
                      self
                      else
                      throw
                        "a port below 1024 needs a privilege the service does not have";
                    };
                workers =
                  lib.mkOption {
                      type = lib.types.int;
                      default = 4;
                      description = "How many workers the service runs.";
                      apply = self: if
                      self > 0 && self <= 16
                      then
                      self
                      else
                      throw "the worker count has to fit the machine";
                    };
              };
            };
          };
        };
        config = { };
      };
      "examples/module/options" = { config, lib, ... }: let
        cfg = config.examples.module.options;
      in
      {
        _file = "examples/module/options.nxl:3";
        options = {
          examples = {
            module = {
              options = {
                database = {
                  name =
                    lib.mkOption { type = lib.types.str; default = "demo"; };
                  port =
                    lib.mkOption { type = lib.types.port; default = 5432; };
                };
                domain =
                  lib.mkOption {
                      type = lib.types.str;
                      description =
                        "The domain the demo is reached under; a doc annotation rides beside it.";
                      example = "host1.lan";
                    };
                enable =
                  lib.mkOption {
                      type = lib.types.bool;
                      default = false;
                      description = "Serve the demo on this host.";
                    };
                hardware = {
                  monitors = {
                    primary =
                      lib.mkOption { type = lib.types.str; default = "HDMI-1"; };
                  };
                };
                port =
                  lib.mkOption {
                      type = lib.types.port;
                      default = 3002;
                      description = "The port the listener binds.";
                    };
              };
            };
          };
        };
        config = {
          examples = { module = { options = { enable = cfg.domain != ""; }; }; };
        };
      };
      "examples/module/private-options" = { config, lib, ... }: let
        cfg = config.examples.module.private;
      in
      {
        _file = "examples/module/private-options.nxl:3";
        options = {
          examples = {
            module = {
              private = {
                helper =
                  lib.mkOption {
                      type = lib.types.int;
                      default = 1;
                      internal = true;
                    };
                hidden =
                  lib.mkOption {
                      type = lib.types.str;
                      default = "x";
                      internal = true;
                    };
                shown = lib.mkOption { type = lib.types.int; default = 1; };
              };
            };
          };
        };
        config = {
          examples = {
            module = {
              private = { label = cfg.hidden; total = cfg.shown + cfg.helper; };
            };
          };
        };
      };
      "examples/module/reassignment" = { config, lib, ... }: let
        cfg = config.examples.module.reassignment;
        flags = [ "--release" ];
        flags__2 = flags ++ [ "--gpu" ];
        mode = "plain";
        mode__3 =
          if
          cfg.enable
          then
          let
            mode__2 = "enabled";
          in
          mode__2
          else
          mode;
      in
      {
        _file = "examples/module/reassignment.nxl:4";
        options = {
          examples = {
            module = {
              reassignment = {
                enable =
                  lib.mkOption { type = lib.types.bool; default = false; };
              };
            };
          };
        };
        config =
          lib.mkMerge
            [
              {
                examples = {
                  module = {
                    reassignment = {
                      buildFlags = flags;
                      mode = mode__3;
                      runFlags = flags__2;
                    };
                  };
                };
              }
              (lib.mkIf
                cfg.enable
                (let
                  mode__2 = "enabled";
                in
                { }))
            ];
      };
      "examples/module/self" = { config, lib, ... }: let
        cfg = config.examples.module.self;
      in
      {
        _file = "examples/module/self.nxl:3";
        options = {
          examples = {
            module = {
              self = {
                dataDir =
                  lib.mkOption {
                      type = lib.types.path;
                      default = "/var/lib/example";
                    };
              };
            };
          };
        };
        config = {
          examples = {
            module = {
              self = {
                copy = "${cfg.dataDir}";
                nested = { length = builtins.stringLength "${cfg.dataDir}"; };
              };
            };
          };
        };
      };
      "examples/module/use" = { config, lib, ... }: let
        cfg = config.examples.module.use;
      in
      {
        _file = "examples/module/use.nxl:12";
        options = {
          examples = {
            module = {
              use = {
                name =
                  lib.mkOption { type = lib.types.str; default = "world"; };
              };
            };
          };
        };
        config = {
          examples = {
            module = {
              use = { message = "hello, ${cfg.name}"; name = "nxl"; };
            };
          };
        };
      };
      "examples/type/builtin" = { lib, pkgs, ... }: {
        _file = "examples/type/builtin.nxl:3";
        options = {
          examples = {
            types = {
              builtin = {
                alsoPackage =
                  lib.mkOption {
                      type = lib.types.package;
                      default = pkgs.hello;
                    };
                any = lib.mkOption { type = lib.types.raw; default = 1; };
                anything =
                  lib.mkOption { type = lib.types.anything; default = { }; };
                attrs = lib.mkOption { type = lib.types.attrs; default = { }; };
                between =
                  lib.mkOption {
                      type = lib.types.ints.between 1 5;
                      default = 2;
                    };
                bool = lib.mkOption { type = lib.types.bool; default = false; };
                deferred =
                  lib.mkOption {
                      type = lib.types.deferredModule;
                      default = { };
                    };
                dynamic = lib.mkOption { type = lib.types.raw; default = 1; };
                either =
                  lib.mkOption {
                      type = lib.types.either lib.types.int lib.types.str;
                      default = 1;
                    };
                float = lib.mkOption { type = lib.types.float; default = 1.5; };
                int = lib.mkOption { type = lib.types.int; default = 1; };
                json = lib.mkOption { type = lib.types.json; default = { }; };
                lines =
                  lib.mkOption {
                      type = lib.types.lines;
                      default =
                        ''
                          a
                          b'';
                    };
                matching =
                  lib.mkOption {
                      type = lib.types.strMatching "^a+$";
                      default = "aa";
                    };
                nonEmpty =
                  lib.mkOption { type = lib.types.nonEmptyStr; default = "x"; };
                nonEmptyList =
                  lib.mkOption {
                      type = lib.types.nonEmptyListOf lib.types.str;
                      default = [ "x" ];
                    };
                oneOf =
                  lib.mkOption {
                      type =
                        lib.types.oneOf
                          [ lib.types.int lib.types.str lib.types.bool ];
                      default = true;
                    };
                package =
                  lib.mkOption {
                      type = lib.types.package;
                      default = pkgs.hello;
                    };
                path =
                  lib.mkOption {
                      type = lib.types.path;
                      default = "/etc/os-release";
                    };
                port = lib.mkOption { type = lib.types.port; default = 8080; };
                positive =
                  lib.mkOption { type = lib.types.ints.positive; default = 1; };
                raw = lib.mkOption { type = lib.types.raw; default = 1; };
                separated =
                  lib.mkOption {
                      type = lib.types.separatedString ":";
                      default = "a:b";
                    };
                str = lib.mkOption { type = lib.types.str; default = "x"; };
                toml = lib.mkOption { type = lib.types.toml; default = { }; };
                unique =
                  lib.mkOption {
                      type = lib.types.uniq lib.types.str;
                      default = "x";
                    };
                unit = lib.mkOption { type = lib.types.raw; default = null; };
                unsigned =
                  lib.mkOption { type = lib.types.ints.unsigned; default = 0; };
              };
            };
          };
        };
        config = { };
      };
      "examples/type/container" = { lib, ... }: {
        _file = "examples/type/container.nxl:3";
        options = {
          examples = {
            types = {
              container = {
                env =
                  lib.mkOption {
                      type = lib.types.attrsOf lib.types.str;
                      default = { };
                    };
                free = lib.mkOption { type = lib.types.attrs; default = { }; };
                lazy =
                  lib.mkOption {
                      type = lib.types.attrsOf lib.types.int;
                      default = { };
                    };
                list =
                  lib.mkOption {
                      type = lib.types.listOf lib.types.int;
                      default = [ ];
                    };
                maybe =
                  lib.mkOption {
                      type = lib.types.nullOr lib.types.str;
                      default = null;
                    };
                nested =
                  lib.mkOption {
                      type = lib.types.attrsOf (lib.types.listOf lib.types.int);
                      default = { };
                    };
                shaped =
                  lib.mkOption {
                      type =
                        lib.types.attrsOf
                          (lib.types.submodule {
                              options = {
                                port =
                                  lib.mkOption {
                                      type = lib.types.port;
                                      default = 80;
                                    };
                              };
                            });
                      default = { };
                    };
              };
            };
          };
        };
        config = { };
      };
      "examples/type/effect-row" = { lib, ... }: {
        _file = "examples/type/effect-row.nxl:19";
        options = {
          examples = {
            types = {
              effects = {
                hook =
                  lib.mkOption {
                      type = lib.types.functionTo lib.types.str;
                      default = x: "y";
                    };
              };
            };
          };
        };
        config = {
          assertions = [ { assertion = true; message = "the job failed"; } ];
          examples = {
            types = {
              effects = {
                called = "inlined";
                count = 1 + 1;
                written = "adapter";
              };
            };
          };
        };
      };
      "examples/type/enum" = { lib, ... }: {
        _file = "examples/type/enum.nxl:3";
        options = {
          examples = {
            types = {
              enum = {
                level = lib.mkOption { type = lib.types.int; default = 3; };
                mode =
                  lib.mkOption {
                      type = lib.types.enum [ "fast" "safe" ];
                      default = "safe";
                    };
              };
            };
          };
        };
        config = { };
      };
      "examples/type/function" = { lib, ... }: {
        _file = "examples/type/function.nxl:3";
        options = {
          examples = {
            types = {
              function = {
                callback =
                  lib.mkOption {
                      type = lib.types.functionTo lib.types.str;
                      default = x: "y";
                    };
                multi =
                  lib.mkOption {
                      type =
                        lib.types.functionTo
                          (lib.types.functionTo lib.types.str);
                      default = x: y: let
                        __contract = y;
                      in
                      if
                      builtins.isString __contract
                      then
                      __contract
                      else
                      throw "nxl: the value does not have the shape Str";
                    };
              };
            };
          };
        };
        config = { };
      };
      "examples/type/generic" = { config, lib, ... }: let
        cfg = config;
      in
      {
        _file = "examples/type/generic.nxl:23";
        options = {
          base = lib.mkOption { type = lib.types.int; default = 1; };
          pair =
            lib.mkOption {
                type = lib.types.raw;
                default = { fst = 1; snd = "x"; };
              };
        };
        config = {
          base = 21;
          examples = { types = { generic = { value = cfg.base * 2; }; }; };
        };
      };
      "examples/type/record" = { config, lib, ... }: let
        cfg = config.examples.types.record;
        keep = x: x;
        kept = keep { name = "a"; extra = 1; };
      in
      {
        _file = "examples/type/record.nxl:3";
        options = {
          examples = {
            types = {
              record = {
                free =
                  lib.mkOption {
                      type = lib.types.attrsOf lib.types.raw;
                      default = { a = 1; };
                    };
                settings =
                  lib.mkOption {
                      type =
                        lib.types.submodule {
                            options = {
                              a =
                                lib.mkOption {
                                    type = lib.types.int;
                                    default = 1;
                                  };
                              b = lib.mkOption { type = lib.types.str; };
                            };
                          };
                      default = { b = "x"; };
                    };
                shape =
                  lib.mkOption {
                      type = lib.types.raw;
                      default = { a = 1; b = "y"; };
                    };
              };
            };
          };
        };
        config = {
          examples = {
            types = { record = { tail = kept.extra; usesA = cfg.settings.a; }; };
          };
        };
      };
      "examples/type/refine" = { lib, builtins, toString, ... }: {
        _file = "examples/type/refine.nxl:4";
        options = {
          examples = {
            types = {
              refine = {
                channel =
                  lib.mkOption {
                      type = lib.types.str;
                      default = "stable";
                      apply = self: if
                      (builtins.match "^[a-z]+$" self) != null
                      then
                      self
                      else
                      throw
                        "nxl: examples/type/refine.nxl:12: examples.types.refine.channel does not match matches(\"^[a-z]+$\")";
                    };
                dataDir =
                  lib.mkOption {
                      type = lib.types.path;
                      default = "/var/lib/example";
                      apply = self: if
                      (lib.hasPrefix "/var/lib/" (toString self))
                      ||
                      (toString self) == "/var/lib"
                      then
                      self
                      else
                      throw
                        "nxl: examples/type/refine.nxl:9: examples.types.refine.dataDir is not under \"/var/lib\"";
                    };
                levels =
                  lib.mkOption {
                      type = lib.types.listOf lib.types.int;
                      default = [ 1 2 3 ];
                      apply = self: if
                      builtins.all (element: element >= 1 && element <= 10) self
                      then
                      self
                      else
                      throw
                        "nxl: examples/type/refine.nxl:10: examples.types.refine.levels does not satisfy all(1 .. 10)";
                    };
                name =
                  lib.mkOption {
                      type = lib.types.str;
                      default = "a.nix";
                      apply = self: if
                      (lib.hasPrefix "a" self) && (lib.hasSuffix ".nix" self)
                      then
                      self
                      else
                      throw
                        "nxl: examples/type/refine.nxl:7: examples.types.refine.name does not satisfy startsWith(\"a\") && endsWith(\".nix\")";
                    };
                ordered =
                  lib.mkOption {
                      type = lib.types.listOf lib.types.int;
                      default = [ 1 2 3 ];
                      apply = self: if
                      self == (builtins.sort builtins.lessThan self)
                      then
                      self
                      else
                      throw
                        "nxl: examples/type/refine.nxl:11: examples.types.refine.ordered is not sorted";
                    };
                port =
                  lib.mkOption {
                      type = lib.types.int;
                      default = 8080;
                      apply = self: if
                      self >= 1 && self <= 65535
                      then
                      self
                      else
                      throw
                        "nxl: examples/type/refine.nxl:6: examples.types.refine.port is not within 1 .. 65535";
                    };
                settings =
                  lib.mkOption {
                      type = lib.types.raw;
                      default = { port = 8080; };
                      apply = self: if
                      self.port > 0
                      then
                      self
                      else
                      throw
                        "nxl: examples/type/refine.nxl:14: examples.types.refine.settings does not satisfy self.port > 0";
                    };
                short =
                  lib.mkOption {
                      type = lib.types.str;
                      default = "abc";
                      apply = self: if
                      (builtins.stringLength self) <= 3
                      then
                      self
                      else
                      throw
                        "nxl: examples/type/refine.nxl:8: examples.types.refine.short is longer than 3";
                    };
                workers =
                  lib.mkOption {
                      type = lib.types.int;
                      default = 4;
                      apply = self: if
                      self > 0 && self < 10
                      then
                      self
                      else
                      throw
                        "nxl: examples/type/refine.nxl:13: examples.types.refine.workers does not satisfy self > 0 && self < 10";
                    };
              };
            };
          };
        };
        config = { };
      };
      "examples/type/secret" = { config, lib, ... }: {
        _file = "examples/type/secret.nxl:3";
        options = {
          examples = {
            types = {
              secret = {
                label =
                  lib.mkOption {
                      type = lib.types.str;
                      default = "the token stays out of the product";
                    };
                record =
                  lib.mkOption {
                      type =
                        lib.types.submodule {
                            options = {
                              label =
                                lib.mkOption {
                                    type = lib.types.str;
                                    default = "a";
                                  };
                              token = lib.mkOption { type = lib.types.str; };
                            };
                          };
                      default = { token = config.examples.types.secret.token; };
                    };
                token = lib.mkOption { type = lib.types.str; };
              };
            };
          };
        };
        config = { };
      };
      "examples/type/static" = { lib, ... }: {
        _file = "examples/type/static.nxl:3";
        options = {
          examples = {
            types = {
              static = {
                label = lib.mkOption { type = lib.types.str; default = "x"; };
              };
            };
          };
        };
        config = { };
      };
      "examples/type/variant" = { config, lib, ... }: let
        cfg = config.examples.types.variant;
      in
      {
        _file = "examples/type/variant.nxl:5";
        options = {
          examples = {
            types = {
              variant = {
                backend =
                  lib.mkOption {
                      type = lib.types.anything;
                      default = "sqlite";
                    };
              };
            };
          };
        };
        config = {
          examples = {
            types = {
              variant = {
                url = let
                  __match = cfg.backend;
                in
                if
                (if builtins.isAttrs __match then __match.tag else __match)
                ==
                "sqlite"
                then
                "sqlite3"
                else
                if
                (if builtins.isAttrs __match then __match.tag else __match)
                ==
                "postgres"
                then
                let
                  host = __match.host;
                  port = __match.port;
                in
                "postgresql://${host}:${toString port}"
                else
                let
                  socket = __match.payload;
                in
                "mysql://${socket}";
              };
            };
          };
        };
      };
      "examples/expression/ascription" = let
        exe = let
          __contract = "ripgrep";
        in
        if
        builtins.isString __contract
        then
        __contract
        else
        throw "nxl: the value does not have the shape Str";
        port = let
          __contract = 8080;
        in
        if
        builtins.isInt __contract
        then
        __contract
        else
        throw "nxl: the value does not have the shape Port";
        shape = { a = 1; };
      in
      { exe = exe; port = port; shape = shape; };
      "examples/expression/block-value" = let
        six = let
          doubled = 2 * 2;
        in
        doubled + 2;
      in
      { six = six; };
      "examples/expression/call" = let
        add = a: b: a + b;
        flag = value: value;
        partial = add 1;
        bare = flag { name = "x"; };
        parenthesized = flag { name = "x"; };
      in
      {
        whole = add 1 2;
        partial = partial 2;
        bare = bare;
        parenthesized = parenthesized;
      };
      "examples/expression/destructure" = let
        record = { a = 1; b = 2; };
        list = [ "x" "y" ];
        a = record.a;
        b = record.b;
        first = builtins.elemAt list 0;
        second = builtins.elemAt list 1;
      in
      { a = a; b = b; first = first; second = second; };
      "examples/expression/for-value" = let
        doubled = builtins.map (n: n * 2) [ 1 2 3 ];
        names =
          builtins.map
            (__arg: let
              name = __arg.name;
            in
            name)
            [ { name = "a"; } { name = "b"; } ];
      in
      { doubled = doubled; names = names; };
      "examples/expression/if" = let
        smaller = if 1 < 2 then 1 else 2;
        label = if "a" == "b" then "same" else "different";
        noBraces = if 1 < 2 then "yes" else "no";
      in
      { smaller = smaller; label = label; noBraces = noBraces; };
      "examples/expression/imported" = { name = "imported"; };
      "examples/expression/index" = let
        xs = [ "a" "b" "c" ];
        f = x: x;
        first = builtins.elemAt xs 0;
        afterCall = builtins.elemAt (f xs) 1;
      in
      { first = first; afterCall = afterCall; };
      "examples/expression/lambda" = let
        double = n: n * 2;
        add = a: b: a + b;
        nameOf = { name, ... }: name;
        withDefault = { a, b ? 1, ... }: a + b;
        typed = port: port;
        id = x: x;
      in
      {
        double = double 2;
        add = add 1 2;
        name = nameOf { name = "demo"; other = 1; };
        withDefault = withDefault { a = 1; };
        typed = typed 8080;
        int = id 1;
        text = id "one";
      };
      "examples/expression/list" = let
        tools = [ "ripgrep" "fd" "jq" ];
        services = [ { name = "a"; } { name = "b"; port = 3002; } ];
        empty = [ ];
      in
      { tools = tools; services = services; empty = empty; };
      "examples/expression/match" = let
        describe = backend: let
          __match = backend;
        in
        if
        (if builtins.isAttrs __match then __match.tag else __match) == "sqlite"
        then
        "sqlite3"
        else
        if
        (if builtins.isAttrs __match then __match.tag else __match)
        ==
        "postgres"
        then
        let
          host = __match.host;
          port = __match.port;
        in
        "postgresql://${host}:${toString port}"
        else
        let
          socket = __match.payload;
        in
        "mysql://${socket}";
      in
      {
        sqlite = describe "sqlite";
        postgres = describe { host = "db.lan"; port = 5432; tag = "postgres"; };
        mysql = describe { payload = "/run/mysqld.sock"; tag = "mysql"; };
      };
      "examples/expression/numbers" = {
        decimal = 1000;
        hex = 31;
        octal = 15;
        binary = 170;
        float = 2.5;
        exponent = 1500.0;
        yes = true;
        no = false;
        nothing = null;
      };
      "examples/expression/operator" = { builtins, ... }: let
        exe = let
          __contract = "ripgrep";
        in
        if
        builtins.isString __contract
        then
        __contract
        else
        throw "nxl: the value does not have the shape Str";
        range = builtins.genList (i: 1 + i) (3 - 1 + 1);
        sum = 1 + 2 * 3;
        text = "a" + "b";
        path = ./examples/expression/expression + "/file.nxl";
        list = [ 1 ] ++ [ 2 ];
        merged = { a = 1; } // { b = 2; };
        fallback = { a = 1; }.b or 0;
        present = { a = 1; } ? a;
        remainder = let
          __mod = 5;
          __mod_by = 2;
        in
        __mod - __mod / __mod_by * __mod_by;
        grouped = let
          __mod = 2 * 3;
          __mod_by = 4;
        in
        __mod - __mod / __mod_by * __mod_by;
        negative = -1;
        both = !(1 == 2) && 2 <= 3;
      in
      {
        exe = exe;
        range = range;
        sum = sum;
        text = text;
        path = path;
        list = list;
        merged = merged;
        fallback = fallback;
        present = present;
        remainder = remainder;
        grouped = grouped;
        negative = negative;
        both = both;
      };
      "examples/expression/paths" = let
        name = "imported";
      in
      {
        relative = self."examples/expression/imported";
        sibling = self."examples/file/imported";
        absolute = /etc/os-release;
        interpolated = ./examples/expression/${name}.nix;
        fromRoot = self."examples/file/imported";
      };
      "examples/expression/pattern-default" = let
        withDefault = { a, b ? 1, ... }: a + b;
      in
      { one = withDefault { a = 1; }; two = withDefault { a = 1; b = 5; }; };
      "examples/expression/pattern-nested" = let
        rename = __arg: let
          y = __arg.x;
        in
        y;
        nested = __arg: let
          x = __arg.point.x;
          y = __arg.point.y;
        in
        x + y;
        listInRecord = __arg: let
          head = builtins.elemAt __arg.list 0;
          tail = builtins.elemAt __arg.list 1;
        in
        head;
        value = { point = { x = 1; y = 2; }; list = [ 3 4 ]; };
      in
      {
        rename = rename { x = "v"; };
        nested = nested value;
        head = listInRecord value;
      };
      "examples/expression/pipe" = { lib, ... }: let
        tools = [ "ripgrep" "fd" "jq" ];
        upper =
          lib.pipe
            tools
            [
              (builtins.filter (name: name != "fd"))
              (builtins.map (name: name + "!"))
            ];
        stepped =
          lib.pipe
            tools
            [
              (builtins.filter (name: name != "jq"))
              (builtins.map (name: name + "!"))
            ];
        placed =
          lib.pipe tools [ (_: builtins.elem _ [ "fd" ]) builtins.length ];
      in
      { upper = upper; stepped = stepped; placed = placed; };
      "examples/expression/quote" = let
        lazy = builtins.toString 1;
      in
      { value = lazy; };
      "examples/expression/record" = let
        defaults = { retries = 3; timeout = 30; };
        settings = defaults // { timeout = 60; verbose = false; };
        name = "demo";
      in
      {
        settings = settings;
        dotted = { server = { DOMAIN = "host1.lan"; port = 3002; }; };
        quoted = { "org/gnome" = { }; };
        punned = { settings = settings; };
        computed = { ${name} = true; };
        hasVerbose = settings ? verbose;
      };
      "examples/expression/select" = let
        r = { a = 1; b = 2; c = 3; };
        pair = { a = r.a; c = r.c; };
      in
      { pair = pair; };
      "examples/expression/strings" = let
        name = "forgejo";
        greeting = "hello ${name}";
        script =
          ''

              echo "${greeting}"
          '';
        shell =
          ''

              echo "''${HOME:-/tmp}"
              echo "${name}"
          '';
      in
      { greeting = greeting; script = script; shell = shell; };
      "examples/expression/using" = let
        scope = { rg = "ripgrep"; fd = "fd"; };
        tools = [ scope.rg scope.fd ];
      in
      { tools = tools; };
      "examples/file/comments" = { line = true; block = true; doc = true; };
      "examples/file/file-value" = let
        name = "file-value";
        inputs = [ self."examples/file/imported" ];
      in
      { name = name; inputs = inputs; };
      "examples/file/import" = let
        facts = import ./imported.nix;
        helpers = self."@std/nix";
      in
      {
        release = facts.release;
        compiled = self."examples/file/imported";
        guarded = helpers.optional true "x";
      };
      "examples/file/imported" = { release = "2.0.0"; greeting = "hello"; };
      "examples/file/interface" = let
        Postgres = {
          describe = connection: "postgres://${connection.host}:${toString
            connection.port}";
        };
      in
      {
        example =
          "postgres://${{ host = "db.lan"; port = 5432; }.host}:${toString
            { host = "db.lan"; port = 5432; }.port}";
      };
      "examples/file/top-level-let" = let
        release = "1.2.1";
        url = "https://example.org/tool-${release}.tar.gz";
        factorial = n: if n < 2 then 1 else n * (factorial (n - 1));
      in
      { release = release; url = url; factorial = factorial 5; };
      "examples/file/type-alias" = let
        backend = { host = "db.lan"; port = 5432; tag = "postgres"; };
        pair = { fst = "left"; snd = 1; };
        port = 8080;
      in
      { backend = backend; pair = pair; port = port; };
      "std/flake" = let
        matchAttrs = pattern: attrs: builtins.all
          (name: (builtins.hasAttr name attrs)
          &&
          (if
          builtins.isAttrs pattern.${name}
          then
          (builtins.isAttrs attrs.${name})
          &&
          (matchAttrs pattern.${name} attrs.${name})
          else
          pattern.${name} == attrs.${name}))
          (builtins.attrNames pattern);
        platformMatch = platform: pattern: if
        builtins.isString pattern
        then
        platform ? system && pattern == platform.system
        else
        if
        pattern ? parsed
        then
        matchAttrs pattern platform
        else
        matchAttrs { parsed = pattern; } platform;
        availableOn = platform: package: (!(package ? meta.platforms)
        ||
        (builtins.any
          (pattern: platformMatch platform pattern)
          package.meta.platforms))
        &&
        (!(package ? meta.badPlatforms)
        ||
        !(builtins.any
          (pattern: platformMatch platform pattern)
          package.meta.badPlatforms));
        prelude = {
          fix = function: let
            fixed = function fixed;
          in
          fixed;
          excluded = patterns: name: builtins.any
            (pattern: (builtins.match pattern name) != null)
            patterns;
          filterAttrs = predicate: set: builtins.listToAttrs
            (builtins.concatMap
              (name: if
              predicate name set.${name}
              then
              [ { name = name; value = set.${name}; } ]
              else
              [ ])
              (builtins.attrNames set));
          mapAttrs = function: set: builtins.listToAttrs
            (builtins.map
              (name: { name = name; value = function name set.${name}; })
              (builtins.attrNames set));
          mapAttrsToList = function: set: builtins.map
            (name: function name set.${name})
            (builtins.attrNames set);
          genAttrs = names: function: builtins.listToAttrs
            (builtins.map (name: { name = name; value = function name; }) names);
          nameValuePair = name: value: { name = name; value = value; };
          isDerivation = value: (builtins.isAttrs value)
          &&
          (value.type or "") == "derivation";
          callPackageWith = autoArgs: file: args: let
            applied =
              (builtins.intersectAttrs (builtins.functionArgs file) autoArgs)
              //
              args;
          in
          file applied;
        };
        checksOf = parts: lib: built: name: let
          value = built.${name};
        in
        if
        value ? passthru && value.passthru ? tests
        then
        lib.mapAttrs'
          (check: derivation: lib.nameValuePair "${name}-${check}" derivation)
          (lib.filterAttrs
            (_check: derivation: lib.isDerivation derivation)
            value.passthru.tests)
        else
        { };
        packageModule = parts: { lib, ... }: {
          config = {
            overlays = lib.mkAfter [ parts.repoOverlay ];
            repoPackagesOf = system: parts.packages.${system};
            derivedChecksOf = system: builtins.foldl'
              (accumulated: name: accumulated
              //
              (checksOf parts lib parts.packages.${system} name))
              { }
              (builtins.attrNames parts.packages.${system});
          };
        };
      in
      {
        constructors = {
          host = {
            input = "nixpkgs";
            system = "nixosSystem";
            package_set = "none";
            args = "specialArgs";
            overlays = "module";
          };
          home = {
            input = "home-manager";
            system = "homeManagerConfiguration";
            package_set = "pkgs";
            args = "extraSpecialArgs";
            overlays = "none";
          };
          darwin = {
            input = "nix-darwin";
            system = "darwinSystem";
            package_set = "none";
            args = "specialArgs";
            overlays = "module";
          };
        };
        export_slots = {
          packages = "packages";
          dev_shells = "devShells";
          checks = "checks";
          overlay = [ "overlays" "default" ];
          modules = "moduleOutputs";
        };
        check_name = "{package}-{check}";
        home_users = {
          input = "home-manager";
          module = [ "nixosModules" "home-manager" ];
          settings = "home-manager";
        };
        configuration = parts: let
          row = parts.row;
          framework = builtins.getAttr parts.row.input parts.inputs;
          call = builtins.getAttr row.system framework.lib;
          instance =
            if
            parts.environment == null
            then
            null
            else
            parts.environment parts.system;
          platform =
            if
            row.package_set == "pkgs" || instance == null
            then
            [ ]
            else
            [ { nixpkgs = { hostPlatform = parts.system; pkgs = instance; }; } ];
          overlays =
            if
            row.overlays == "none" || parts.overlays == [ ]
            then
            [ ]
            else
            [ { nixpkgs = { overlays = parts.overlays; }; } ];
          placed =
            if
            row.package_set == "pkgs"
            then
            if parts.environment == null then { } else { pkgs = instance; }
            else
            { system = parts.system; };
        in
        call
          (placed
          //
          { ${row.args} = { inputs = parts.inputs; } // parts.special; }
          //
          { modules = platform ++ overlays ++ parts.modules; });
        environment = parts: system: (import parts.base)
          ({ system = system; overlays = parts.overlays; }
          //
          (if parts.config == null then { } else parts.config));
        all = parts: final: prev: prelude.fix
          (self: let
            system = final.stdenv.hostPlatform.system;
            bound =
              builtins.mapAttrs (_name: value: value system) parts.bindings;
            scope =
              final // self // { prev = parts.packagesEnvPrev system; } // bound;
            one = name: if
            builtins.hasAttr name parts.table.keyed
            then
            builtins.getAttr name (parts.table.files.${name} { pkgs = final; })
            else
            prelude.callPackageWith scope parts.table.files.${name} { };
          in
          builtins.listToAttrs
            (builtins.map
              (name: { name = name; value = one name; })
              (builtins.attrNames parts.table.files)));
        overlay = parts: final: prev: prelude.filterAttrs
          (name: _package: !(prelude.excluded parts.excluded name)
          &&
          ((builtins.elem name parts.table.overlay)
          ||
          !(builtins.hasAttr name prev)))
          (parts.repoAll final prev);
        packages = parts: prelude.genAttrs
          parts.systems
          (system: (parts.moduleOutputs.packages.${system} or { })
          //
          (prelude.filterAttrs
            (name: value: !(prelude.excluded parts.excluded name)
            &&
            (prelude.isDerivation value)
            &&
            (availableOn (parts.packagesEnv system).stdenv.hostPlatform value))
            (parts.repoAll
              (parts.packagesEnv system)
              (parts.packagesEnvPrev system))));
        homeUsers = parts: parts.options
        //
        {
          users =
            (if
            parts.loop == null
            then
            { }
            else
            builtins.listToAttrs
              (builtins.map
                (user: { name = user; value = parts.loop.imports; })
                parts.loop.source))
            //
            parts.users;
        };
        packageModule = packageModule;
        devShells = parts: prelude.genAttrs
          parts.systems
          (system: (parts.moduleOutputs.devShells.${system} or { })
          //
          (prelude.mapAttrs
            (_name: package: (parts.packagesEnv system).mkShell {
                inputsFrom = [ package ];
                buildInputs = package.passthru.devInputs or [ ];
              })
            parts.packages.${system}));
        checks = parts: prelude.genAttrs
          parts.systems
          (system: (parts.moduleOutputs.checks.${system} or { })
          //
          (builtins.listToAttrs
            (builtins.concatMap
              (name: prelude.mapAttrsToList
                (check: value: {
                  name =
                    builtins.replaceStrings
                      [ "{package}" "{check}" ]
                      [ name check ]
                      parts.checkPattern;
                  value = value;
                })
                (parts.packages.${system}.${name}.passthru.tests or { }))
              (builtins.attrNames parts.packages.${system}))));
        exported = parts: let
          of = table: name: table.${name} or { };
          gen = systems: body: builtins.listToAttrs
            (builtins.map
              (system: { name = system; value = body system; })
              systems);
          host_values =
            (builtins.attrValues (parts.hosts or { }))
            ++
            ((builtins.filter
              (entry: (builtins.isAttrs entry) && entry ? checks))
              (builtins.attrValues (parts.slots.nixosConfigurations or { })));
          host_checks = system: builtins.foldl'
            (accumulated: host: if
            host.system == system
            then
            accumulated // host.checks
            else
            accumulated)
            { }
            host_values;
          per_system = [ "packages" "devShells" "checks" "apps" ];
          frameworks = [
            "nixosConfigurations"
            "homeConfigurations"
            "darwinConfigurations"
          ];
          unwrap = entries: (builtins.mapAttrs
            (_: entry: if
            (builtins.isAttrs entry) && entry ? configuration
            then
            entry.configuration
            else
            entry))
            entries;
          merge = slot: entries: if
          (builtins.elem slot per_system) && (builtins.isAttrs entries)
          then
          (gen parts.systems)
            (system: ((of (parts.outputs.${slot} or { })) system)
            //
            ((of entries) system))
          else
          if
          builtins.isAttrs entries
          then
          (parts.outputs.${slot} or { })
          //
          (if builtins.elem slot frameworks then unwrap entries else entries)
          else
          entries;
          merged = parts.outputs // (builtins.mapAttrs merge parts.slots);
        in
        merged
        //
        {
          checks =
            (gen parts.systems)
              (system: ((of (merged.checks or { })) system)
              //
              (host_checks system));
        };
      };
      "std/nix" = {
        mkDefault = lib: value: lib.mkDefault value;
        mkForce = lib: value: lib.mkForce value;
        mkIf = lib: condition: value: lib.mkIf condition value;
        optional = condition: value: if condition then [ value ] else [ ];
        optionalAttrs = condition: attrs: if condition then attrs else { };
        makeBinPath = lib: packages: lib.makeBinPath packages;
        versionOf = lib: package: lib.getVersion package;
      };
      "std/pkg" = {
        stdenvBuilder = pkgs: {
          build = spec: pkgs.stdenv.mkDerivation spec;
          override = base: patch: base.overrideAttrs (_old: patch);
        };
      };
      "std/stdenv" = {
        builder = [ "stdenv" "mkDerivation" ];
        override_attrs = "overrideAttrs";
        override_args = "override";
        inputs = {
          tool = "nativeBuildInputs";
          lib = "buildInputs";
          runtime = "propagatedBuildInputs";
          test = "nativeCheckInputs";
        };
        default_input = "buildInputs";
        inherited_inputs = [
          "nativeBuildInputs"
          "buildInputs"
          "checkInputs"
          "propagatedBuildInputs"
        ];
        wrap_input = "nativeBuildInputs";
        wrap_program = "makeBinaryWrapper";
        library_role = "lib";
        path_role = "path";
        dev_role = { role = "dev"; passthru = "devInputs"; };
        phase_suffix = "Phase";
        hooks = [
          "preUnpack"
          "postUnpack"
          "prePatch"
          "postPatch"
          "preConfigure"
          "postConfigure"
          "preBuild"
          "postBuild"
          "preCheck"
          "postCheck"
          "preInstall"
          "postInstall"
          "preFixup"
          "postFixup"
        ];
        phase_header = "set -eo pipefail";
        hook_prefix = "runHook pre";
        hook_suffix = "runHook post";
        wrap_script = {
          all = "$out/bin/*";
          open = "for program in ";
          do =
            ''
              ; do
            '';
          skip =
            ''
                [ -e "$program" ] || continue
            '';
          wrap =
            ''
                set +u
                wrapProgram "$program" --prefix PATH : '';
          close =
            ''

              done
            '';
          bin = "$out/bin/";
        };
        patches = "patches";
        patch_series = "series";
      };
      "@std/nix" = {
        mkDefault = lib: value: lib.mkDefault value;
        mkForce = lib: value: lib.mkForce value;
        mkIf = lib: condition: value: lib.mkIf condition value;
        optional = condition: value: if condition then [ value ] else [ ];
        optionalAttrs = condition: attrs: if condition then attrs else { };
        makeBinPath = lib: packages: lib.makeBinPath packages;
        versionOf = lib: package: lib.getVersion package;
      };
      "@std/pkg" = {
        stdenvBuilder = pkgs: {
          build = spec: pkgs.stdenv.mkDerivation spec;
          override = base: patch: base.overrideAttrs (_old: patch);
        };
      };
      "@std/flake" = let
        matchAttrs = pattern: attrs: builtins.all
          (name: (builtins.hasAttr name attrs)
          &&
          (if
          builtins.isAttrs pattern.${name}
          then
          (builtins.isAttrs attrs.${name})
          &&
          (matchAttrs pattern.${name} attrs.${name})
          else
          pattern.${name} == attrs.${name}))
          (builtins.attrNames pattern);
        platformMatch = platform: pattern: if
        builtins.isString pattern
        then
        platform ? system && pattern == platform.system
        else
        if
        pattern ? parsed
        then
        matchAttrs pattern platform
        else
        matchAttrs { parsed = pattern; } platform;
        availableOn = platform: package: (!(package ? meta.platforms)
        ||
        (builtins.any
          (pattern: platformMatch platform pattern)
          package.meta.platforms))
        &&
        (!(package ? meta.badPlatforms)
        ||
        !(builtins.any
          (pattern: platformMatch platform pattern)
          package.meta.badPlatforms));
        prelude = {
          fix = function: let
            fixed = function fixed;
          in
          fixed;
          excluded = patterns: name: builtins.any
            (pattern: (builtins.match pattern name) != null)
            patterns;
          filterAttrs = predicate: set: builtins.listToAttrs
            (builtins.concatMap
              (name: if
              predicate name set.${name}
              then
              [ { name = name; value = set.${name}; } ]
              else
              [ ])
              (builtins.attrNames set));
          mapAttrs = function: set: builtins.listToAttrs
            (builtins.map
              (name: { name = name; value = function name set.${name}; })
              (builtins.attrNames set));
          mapAttrsToList = function: set: builtins.map
            (name: function name set.${name})
            (builtins.attrNames set);
          genAttrs = names: function: builtins.listToAttrs
            (builtins.map (name: { name = name; value = function name; }) names);
          nameValuePair = name: value: { name = name; value = value; };
          isDerivation = value: (builtins.isAttrs value)
          &&
          (value.type or "") == "derivation";
          callPackageWith = autoArgs: file: args: let
            applied =
              (builtins.intersectAttrs (builtins.functionArgs file) autoArgs)
              //
              args;
          in
          file applied;
        };
        checksOf = parts: lib: built: name: let
          value = built.${name};
        in
        if
        value ? passthru && value.passthru ? tests
        then
        lib.mapAttrs'
          (check: derivation: lib.nameValuePair "${name}-${check}" derivation)
          (lib.filterAttrs
            (_check: derivation: lib.isDerivation derivation)
            value.passthru.tests)
        else
        { };
        packageModule = parts: { lib, ... }: {
          config = {
            overlays = lib.mkAfter [ parts.repoOverlay ];
            repoPackagesOf = system: parts.packages.${system};
            derivedChecksOf = system: builtins.foldl'
              (accumulated: name: accumulated
              //
              (checksOf parts lib parts.packages.${system} name))
              { }
              (builtins.attrNames parts.packages.${system});
          };
        };
      in
      {
        constructors = {
          host = {
            input = "nixpkgs";
            system = "nixosSystem";
            package_set = "none";
            args = "specialArgs";
            overlays = "module";
          };
          home = {
            input = "home-manager";
            system = "homeManagerConfiguration";
            package_set = "pkgs";
            args = "extraSpecialArgs";
            overlays = "none";
          };
          darwin = {
            input = "nix-darwin";
            system = "darwinSystem";
            package_set = "none";
            args = "specialArgs";
            overlays = "module";
          };
        };
        export_slots = {
          packages = "packages";
          dev_shells = "devShells";
          checks = "checks";
          overlay = [ "overlays" "default" ];
          modules = "moduleOutputs";
        };
        check_name = "{package}-{check}";
        home_users = {
          input = "home-manager";
          module = [ "nixosModules" "home-manager" ];
          settings = "home-manager";
        };
        configuration = parts: let
          row = parts.row;
          framework = builtins.getAttr parts.row.input parts.inputs;
          call = builtins.getAttr row.system framework.lib;
          instance =
            if
            parts.environment == null
            then
            null
            else
            parts.environment parts.system;
          platform =
            if
            row.package_set == "pkgs" || instance == null
            then
            [ ]
            else
            [ { nixpkgs = { hostPlatform = parts.system; pkgs = instance; }; } ];
          overlays =
            if
            row.overlays == "none" || parts.overlays == [ ]
            then
            [ ]
            else
            [ { nixpkgs = { overlays = parts.overlays; }; } ];
          placed =
            if
            row.package_set == "pkgs"
            then
            if parts.environment == null then { } else { pkgs = instance; }
            else
            { system = parts.system; };
        in
        call
          (placed
          //
          { ${row.args} = { inputs = parts.inputs; } // parts.special; }
          //
          { modules = platform ++ overlays ++ parts.modules; });
        environment = parts: system: (import parts.base)
          ({ system = system; overlays = parts.overlays; }
          //
          (if parts.config == null then { } else parts.config));
        all = parts: final: prev: prelude.fix
          (self: let
            system = final.stdenv.hostPlatform.system;
            bound =
              builtins.mapAttrs (_name: value: value system) parts.bindings;
            scope =
              final // self // { prev = parts.packagesEnvPrev system; } // bound;
            one = name: if
            builtins.hasAttr name parts.table.keyed
            then
            builtins.getAttr name (parts.table.files.${name} { pkgs = final; })
            else
            prelude.callPackageWith scope parts.table.files.${name} { };
          in
          builtins.listToAttrs
            (builtins.map
              (name: { name = name; value = one name; })
              (builtins.attrNames parts.table.files)));
        overlay = parts: final: prev: prelude.filterAttrs
          (name: _package: !(prelude.excluded parts.excluded name)
          &&
          ((builtins.elem name parts.table.overlay)
          ||
          !(builtins.hasAttr name prev)))
          (parts.repoAll final prev);
        packages = parts: prelude.genAttrs
          parts.systems
          (system: (parts.moduleOutputs.packages.${system} or { })
          //
          (prelude.filterAttrs
            (name: value: !(prelude.excluded parts.excluded name)
            &&
            (prelude.isDerivation value)
            &&
            (availableOn (parts.packagesEnv system).stdenv.hostPlatform value))
            (parts.repoAll
              (parts.packagesEnv system)
              (parts.packagesEnvPrev system))));
        homeUsers = parts: parts.options
        //
        {
          users =
            (if
            parts.loop == null
            then
            { }
            else
            builtins.listToAttrs
              (builtins.map
                (user: { name = user; value = parts.loop.imports; })
                parts.loop.source))
            //
            parts.users;
        };
        packageModule = packageModule;
        devShells = parts: prelude.genAttrs
          parts.systems
          (system: (parts.moduleOutputs.devShells.${system} or { })
          //
          (prelude.mapAttrs
            (_name: package: (parts.packagesEnv system).mkShell {
                inputsFrom = [ package ];
                buildInputs = package.passthru.devInputs or [ ];
              })
            parts.packages.${system}));
        checks = parts: prelude.genAttrs
          parts.systems
          (system: (parts.moduleOutputs.checks.${system} or { })
          //
          (builtins.listToAttrs
            (builtins.concatMap
              (name: prelude.mapAttrsToList
                (check: value: {
                  name =
                    builtins.replaceStrings
                      [ "{package}" "{check}" ]
                      [ name check ]
                      parts.checkPattern;
                  value = value;
                })
                (parts.packages.${system}.${name}.passthru.tests or { }))
              (builtins.attrNames parts.packages.${system}))));
        exported = parts: let
          of = table: name: table.${name} or { };
          gen = systems: body: builtins.listToAttrs
            (builtins.map
              (system: { name = system; value = body system; })
              systems);
          host_values =
            (builtins.attrValues (parts.hosts or { }))
            ++
            ((builtins.filter
              (entry: (builtins.isAttrs entry) && entry ? checks))
              (builtins.attrValues (parts.slots.nixosConfigurations or { })));
          host_checks = system: builtins.foldl'
            (accumulated: host: if
            host.system == system
            then
            accumulated // host.checks
            else
            accumulated)
            { }
            host_values;
          per_system = [ "packages" "devShells" "checks" "apps" ];
          frameworks = [
            "nixosConfigurations"
            "homeConfigurations"
            "darwinConfigurations"
          ];
          unwrap = entries: (builtins.mapAttrs
            (_: entry: if
            (builtins.isAttrs entry) && entry ? configuration
            then
            entry.configuration
            else
            entry))
            entries;
          merge = slot: entries: if
          (builtins.elem slot per_system) && (builtins.isAttrs entries)
          then
          (gen parts.systems)
            (system: ((of (parts.outputs.${slot} or { })) system)
            //
            ((of entries) system))
          else
          if
          builtins.isAttrs entries
          then
          (parts.outputs.${slot} or { })
          //
          (if builtins.elem slot frameworks then unwrap entries else entries)
          else
          entries;
          merged = parts.outputs // (builtins.mapAttrs merge parts.slots);
        in
        merged
        //
        {
          checks =
            (gen parts.systems)
              (system: ((of (merged.checks or { })) system)
              //
              (host_checks system));
        };
      };
      "@std/stdenv" = {
        builder = [ "stdenv" "mkDerivation" ];
        override_attrs = "overrideAttrs";
        override_args = "override";
        inputs = {
          tool = "nativeBuildInputs";
          lib = "buildInputs";
          runtime = "propagatedBuildInputs";
          test = "nativeCheckInputs";
        };
        default_input = "buildInputs";
        inherited_inputs = [
          "nativeBuildInputs"
          "buildInputs"
          "checkInputs"
          "propagatedBuildInputs"
        ];
        wrap_input = "nativeBuildInputs";
        wrap_program = "makeBinaryWrapper";
        library_role = "lib";
        path_role = "path";
        dev_role = { role = "dev"; passthru = "devInputs"; };
        phase_suffix = "Phase";
        hooks = [
          "preUnpack"
          "postUnpack"
          "prePatch"
          "postPatch"
          "preConfigure"
          "postConfigure"
          "preBuild"
          "postBuild"
          "preCheck"
          "postCheck"
          "preInstall"
          "postInstall"
          "preFixup"
          "postFixup"
        ];
        phase_header = "set -eo pipefail";
        hook_prefix = "runHook pre";
        hook_suffix = "runHook post";
        wrap_script = {
          all = "$out/bin/*";
          open = "for program in ";
          do =
            ''
              ; do
            '';
          skip =
            ''
                [ -e "$program" ] || continue
            '';
          wrap =
            ''
                set +u
                wrapProgram "$program" --prefix PATH : '';
          close =
            ''

              done
            '';
          bin = "$out/bin/";
        };
        patches = "patches";
        patch_series = "series";
      };
      default = {
        cargo,
        curl,
        git,
        lib,
        makeBinaryWrapper,
        pkgs,
        rustPlatform,
        rustc,
        stdenv
      }: let
        Sys = pkgs;
        pname = "nxl";
        version = manifest.workspace.package.version;
        manifest = builtins.fromTOML (builtins.readFile ./Cargo.toml);
      in
      rustPlatform.buildRustPackage {
          src = ./.;
          cargoLock = { lockFile = ./Cargo.lock; };
          cargoBuildFlags = [ ];
          buildFeatures = [ ];
          nativeBuildInputs = [ makeBinaryWrapper ];
          postFixup =
            ''
              for program in $out/bin/*; do
                [ -e "$program" ] || continue
                set +u
                wrapProgram "$program" --prefix PATH : ${lib.makeBinPath
                [ git curl ]}
              done
            '';
          meta = {
            description =
              "Compile NXL declarations of options, modules and packages into Nix modules";
            license = lib.licenses.mit;
            mainProgram = "nxl";
            platforms = lib.platforms.unix;
          };
          passthru = {
            tests = {
              rust = let
                pname = "nxl-rust";
              in
              stdenv.mkDerivation {
                  src = ./.;
                  nativeBuildInputs = [
                    cargo
                    rustc
                    git
                    rustPlatform.cargoSetupHook
                  ];
                  cargoDeps =
                    rustPlatform.importCargoLock { lockFile = ./Cargo.lock; };
                  CARGO_HOME = "$TMPDIR/cargo";
                  buildPhase =
                    ''
                      set -eo pipefail
                      runHook preBuild
                      export HOME=$TMPDIR
                      cargo test --workspace --offline
                      runHook postBuild
                    '';
                  installPhase =
                    ''
                      set -eo pipefail
                      runHook preInstall
                      touch $out
                      runHook postInstall
                    '';
                  name = pname;
                };
            };
          };
          inherit pname version;
        };
      "examples/package/build" = { pkgs, stdenv }: let
        Sys = pkgs;
        pname = "examples-build";
        version = "1.0.0";
      in
      stdenv.mkDerivation {
          src = ./examples/package;
          doCheck = true;
          cmakeFlags =
            builtins.filter
              (x: (builtins.elem x [ "-Dtests=enabled" ]) == false)
              ([ "-Dtests=enabled" ] ++ [ "-DBUILD_SHARED_LIBS=ON" ]);
          env = { RUST_BACKTRACE = "1"; NIX_PATH = ""; };
          meta = {
            description =
              "A package whose derivation attributes are written and then changed";
          };
          inherit pname version;
        };
      "examples/package/deps" = {
        cmake,
        gettext,
        jq,
        lib,
        makeBinaryWrapper,
        ninja,
        openssl,
        pkg-config,
        pkgs,
        pytestCheckHook,
        ripgrep,
        stdenv,
        zlib
      }: let
        Sys = pkgs;
        pname = "examples-deps";
        version = "1.0.0";
      in
      stdenv.mkDerivation {
          src = ./examples/package;
          nativeBuildInputs = [ cmake ninja pkg-config makeBinaryWrapper ];
          buildInputs = [ gettext ];
          nativeCheckInputs = [ pytestCheckHook ];
          propagatedBuildInputs = [ openssl ];
          postFixup =
            ''
              for program in $out/bin/examples-deps; do
                set +u
                wrapProgram "$program" --prefix PATH : ${lib.makeBinPath [ jq ]}
              done
            '';
          meta = { description = "A package that fills every dependency role"; };
          passthru = { devInputs = [ ripgrep ]; };
          inherit pname version;
        };
      "examples/package/fields" = { pkgs, stdenv }: let
        Sys = pkgs;
        pname = "examples-fields";
        version = "2.1.0";
      in
      stdenv.mkDerivation {
          pname = "examples-fields";
          src = ./examples/package;
          meta = {
            description = "A package that states every top-level field";
          };
          inherit version;
        };
      "examples/package/from" = { pkgs, prev, stdenv }: let
        Sys = pkgs;
        pname = "examples-hello-patched";
        version = "2.12.2";
      in
      (prev.hello.override { withDocs = false; }).overrideAttrs
        (old: {
          patches =
            (old.patches or [ ]) ++ [ ./examples/package/patches/first.patch ];
          postPatch = (old.postPatch or "") + "echo patching ${old.version}";
          postInstall =
            (old.postInstall or "")
            +
            "install -Dm644 README.md $out/share/doc/examples-hello/README.md";
          meta =
            (old.meta or { })
            //
            { description = "The hello package, rebuilt by a from-package"; };
          inherit pname version;
          __intentionallyOverridingVersion = true;
        });
      "examples/package/head" = { lib, pkgs, stdenv }: let
        Sys = pkgs;
        pname = "examples-head";
        version = "1.0.0";
      in
      stdenv.mkDerivation {
          src = ./examples/package;
          meta = {
            description = "The smallest package the packaging language writes";
            license = lib.licenses.mit;
          };
          inherit pname version;
        };
      "examples/package/main" = { pkgs }: {
        examples-main =
          (pkgs.lib.callPackageWith pkgs)
            ({ pkgs, stdenv }: let
              Sys = pkgs;
              pname = "examples-main";
              version = "1.0.0";
            in
            stdenv.mkDerivation {
                src = ./examples/package;
                meta = {
                  description = "A package that names its main program";
                  mainProgram = "examples-main";
                };
                inherit pname version;
              }) { };
        examples-main-derivation =
          (pkgs.lib.callPackageWith pkgs)
            ({ hello, pkgs, stdenv }: let
              Sys = pkgs;
              pname = "examples-main-derivation";
            in
            hello.overrideAttrs (old: { inherit pname; })) { };
      };
      "examples/package/meta" = { lib, pkgs, stdenv }: let
        Sys = pkgs;
        pname = "examples-meta";
        version = "1.0.0";
      in
      stdenv.mkDerivation {
          src = ./examples/package;
          meta = {
            description = "A package whose metadata is written out";
            license = lib.licenses.mit;
            platforms = lib.platforms.unix;
            mainProgram = "examples-meta";
            homepage = "https://example.org/examples-meta";
          };
          inherit pname version;
        };
      "examples/package/mixin" = { cmake, ninja, pkgs, stdenv }: let
        Sys = pkgs;
        pname = "examples-mixin";
        version = "1.0.0";
      in
      stdenv.mkDerivation {
          src = ./examples/package;
          nativeBuildInputs = [ cmake ninja ];
          cmakeFlags = [ "-DBUILD_TESTING=OFF" ];
          meta = {
            description = "A package built through a mixin written beside it";
          };
          inherit pname version;
        };
      "examples/package/passthru" = { pkgs, stdenv }: let
        Sys = pkgs;
        pname = "examples-passthru";
        version = "1.0.0";
      in
      stdenv.mkDerivation {
          src = ./examples/package;
          meta = { description = "A package with attributes a consumer reads"; };
          passthru = { tag = "v${version}"; withDocs = true; };
          inherit pname version;
        };
      "examples/package/patches" = { pkgs, stdenv }: let
        Sys = pkgs;
        pname = "examples-patches";
        version = "1.0.0";
      in
      stdenv.mkDerivation {
          src = ./examples/package;
          patches =
            [ ./examples/package/patches/first.patch ]
            ++
            [ ./examples/package/patches/each/second.patch ];
          meta = {
            description = "A package with one patch and one patch directory";
          };
          inherit pname version;
        };
      "examples/package/phase-steps" = { pkgs, stdenv }: let
        Sys = pkgs;
        pname = "examples-phase-steps";
        version = "1.0.0";
      in
      stdenv.mkDerivation {
          src = ./examples/package;
          buildPhase =
            ''
              set -eo pipefail
              runHook preBuild
              make -j$NIX_BUILD_CORES
              make check
              runHook postBuild
            '';
          meta = {
            description = "A package whose build steps name their order";
          };
          inherit pname version;
        };
      "examples/package/phase" = { pkgs, stdenv }: let
        Sys = pkgs;
        pname = "examples-phase";
        version = "1.0.0";
      in
      stdenv.mkDerivation {
          src = ./examples/package;
          buildPhase =
            ''
              set -eo pipefail
              runHook preBuild
              make
              runHook postBuild
            '';
          checkPhase =
            ''
              set -eo pipefail
              true'';
          postInstall =
            "install -Dm644 README.md $out/share/doc/examples-phase/README.md";
          meta = {
            description =
              "A package that replaces a stage and appends to a hook";
          };
          inherit pname version;
        };
      "examples/package/second-environment" = {
        Unstable,
        pkg-config,
        pkgs,
        stdenv
      }: let
        Sys = pkgs;
        pname = "examples-second-environment";
        version = "1.0.0";
      in
      stdenv.mkDerivation {
          src = ./examples/package;
          propagatedBuildInputs = [ Unstable.openssl ];
          nativeBuildInputs = [ pkg-config ];
          meta = {
            description =
              "A package that reads one name from a second package set";
          };
          inherit pname version;
        };
      "examples/package/tests" = { coreutils, hello, pkgs, stdenv }: let
        Sys = pkgs;
        pname = "examples-tests";
        version = "1.0.0";
      in
      stdenv.mkDerivation {
          src = ./examples/package;
          meta = { description = "A package with two tests beside it"; };
          passthru = {
            tests = {
              smoke = hello;
              body = let
                pname = "examples-tests-body";
              in
              stdenv.mkDerivation {
                  src = ./examples/package;
                  nativeBuildInputs = [ coreutils ];
                  buildPhase =
                    ''
                      set -eo pipefail
                      runHook preBuild
                      echo ok > $out
                      runHook postBuild
                    '';
                  installPhase =
                    ''
                      set -eo pipefail
                      runHook preInstall
                      touch $out
                      runHook postInstall
                    '';
                  name = pname;
                };
            };
          };
          inherit pname version;
        };
      "examples/package/track-source" = { fetchFromGitHub, pkgs, stdenv }: let
        Sys = pkgs;
        pname = "examples-from-source";
        version = release;
        release = "1.0.0";
        revision = "e2ec7b39d6aece630e38554de8412782dc901578";
        upstream = "2.0.0";
      in
      stdenv.mkDerivation {
          src =
            fetchFromGitHub {
                owner = "example";
                repo = "examples-from-source";
                rev = revision;
                hash = "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
              };
          upstreamVersion = upstream;
          meta = {
            description =
              "A package that reads its version out of the source it fetches";
          };
          inherit pname version;
        };
      "examples/package/track" = { fetchFromGitHub, pkgs, stdenv }: let
        Sys = pkgs;
        pname = "examples-tracked";
        version = release;
        release = "1.4.2";
        pinned = "0.9.0";
      in
      stdenv.mkDerivation {
          src =
            fetchFromGitHub {
                owner = "example";
                repo = "examples-tracked";
                rev = "e2ec7b39d6aece630e38554de8412782dc901578";
                hash = "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
              };
          npmDepsHash = "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
          upstreamVersion = pinned;
          meta = {
            description =
              "A package whose version and commit are tracked in the source";
          };
          inherit pname version;
        };
      "examples/package/value" = { coreutils, pkgs, stdenv }: let
        Sys = pkgs;
        pname = "examples-value";
        version = "1.0.0";
      in
      stdenv.mkDerivation {
          src = ./examples/package;
          meta = {
            description =
              "A package that carries a second derivation as a value";
          };
          passthru = {
            helper =
              stdenv.mkDerivation {
                  name = "examples-value-helper";
                  src = ./examples/package;
                  nativeBuildInputs = [ coreutils ];
                  buildPhase =
                    ''
                      set -eo pipefail
                      runHook preBuild
                      mkdir -p $out/bin
                      printf '#!/bin/sh
                      echo helper
                      ' > $out/bin/helper
                      chmod +x $out/bin/helper
                      runHook postBuild
                    '';
                };
          };
          inherit pname version;
        };
      "nxl/table" = {
        files = {
          nxl = self."default";
          examples-build = self."examples/package/build";
          examples-deps = self."examples/package/deps";
          examples-fields = self."examples/package/fields";
          examples-hello-patched = self."examples/package/from";
          examples-head = self."examples/package/head";
          examples-main = self."examples/package/main";
          examples-main-derivation = self."examples/package/main";
          examples-meta = self."examples/package/meta";
          examples-mixin = self."examples/package/mixin";
          examples-passthru = self."examples/package/passthru";
          examples-patches = self."examples/package/patches";
          examples-phase-steps = self."examples/package/phase-steps";
          examples-phase = self."examples/package/phase";
          examples-second-environment =
            self."examples/package/second-environment";
          examples-tests = self."examples/package/tests";
          examples-from-source = self."examples/package/track-source";
          examples-tracked = self."examples/package/track";
          examples-value = self."examples/package/value";
        };
        keyed = { examples-main = true; examples-main-derivation = true; };
        overlay = [ "examples-hello-patched" ];
      };
    };
    __modules = self;
  in
  let
    MainEnv = system: (import inputs.nixpkgs) {
        system = system;
        overlays = [ self.repoOverlay ];
      };
    flakeLib = __modules."@std/flake";
    packagesEnv = MainEnv;
    packagesEnvPrev =
      flakeLib.environment {
          base = inputs.nixpkgs;
          config = null;
          overlays = [ ];
        };
    systems = [ "x86_64-linux" "aarch64-linux" ];
    table = __modules."nxl/table";
    repoAll =
      flakeLib.all {
          table = table;
          packagesEnv = packagesEnv;
          packagesEnvPrev = packagesEnvPrev;
          bindings = { };
        };
    repoOverlay =
      flakeLib.overlay {
          excluded = [ "examples-.*" ];
          table = table;
          packagesEnv = packagesEnv;
          packagesEnvPrev = packagesEnvPrev;
          bindings = { };
          repoAll = repoAll;
        };
    self = { repoOverlay = repoOverlay; };
    moduleOutputs = { };
    packages =
      flakeLib.packages {
          systems = systems;
          moduleOutputs = moduleOutputs;
          excluded = [ "examples-.*" ];
          table = table;
          packagesEnv = packagesEnv;
          packagesEnvPrev = packagesEnvPrev;
          bindings = { };
          repoAll = repoAll;
        };
  in
  { }
  //
  {
    packages = packages;
    devShells =
      flakeLib.devShells {
          systems = systems;
          moduleOutputs = moduleOutputs;
          packagesEnv = packagesEnv;
          packages = packages;
        };
    checks =
      flakeLib.checks {
          systems = systems;
          moduleOutputs = moduleOutputs;
          packages = packages;
          checkPattern = "{package}-{check}";
        };
    overlays = { default = repoOverlay; };
  };
}
