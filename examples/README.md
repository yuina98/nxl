# examples

[中文](README.zh.md)

The tour of the language: each file here introduces one feature, grouped by the category it
belongs to. The comment at the top of a file says what it demonstrates.

| directory | layer |
| --- | --- |
| `file/` | comments, `import`, top-level `let`, `type` aliases, interfaces, `module`, templates, `implements` |
| `expression/` | literals, records, lists, lambdas, calls, operators, pipes, `if`, `for`, blocks, `using`, `match`, `quote`, ascription, indexing, patterns |
| `type/` | builtin type names, containers, record types, function types and effect rows, variants, `Secret`, `Static`, refinements, `Enum`, generics |
| `module/` | options, private options, asserts, the shape and paths of `emit`, `use`, `imports` and `mount`, static and runtime `if`, reassignment, `for`, adapter inlining, ordered lists, `@root`, `self` |
| `package/` | the package body, `deps`, phases and steps, `build`, patches, `main`, `passthru`, tests, `from` and `args`, mixins, version tracking and the lock, several package sets |
| `flake/` | inputs, `env`, `export packages`, slots, the `host(…)`/`home(…)`/`darwin(…)` constructors, the `flake { }` block |

## How this tour is read

Read the comment at the top of a file. `nxl compile PATH..` produces the compiled artifact,
and `nix eval -f FILE` or `nix-instantiate --eval --strict FILE` checks the evaluated result.

The files under `flake/` are compiled to `flake.nix` with `nxl flake`, and their evaluated
result is checked with `nix flake show` or `nix eval .#ATTRIBUTE_PATH`.

### Reading order

**1 Getting started**

- [Comments](file/comments.nxl): the three comment forms.
- [Numbers](expression/numbers.nxl): how numbers and booleans are written.
- [Strings](expression/strings.nxl): the three string forms.
- [A file is a value](file/file-value.nxl): one file is one value.

**2 Files and paths**

- [import](file/import.nxl): read another file in.
- [Paths](expression/paths.nxl): how a path is written.

**3 The value language**

- [Records](expression/record.nxl): how a record is written.
- [Lists](expression/list.nxl): how a list is written.
- [lambda](expression/lambda.nxl): how a function is written.
- [Calls](expression/call.nxl): calls and arguments.
- [The value of a block](expression/block-value.nxl): how a block is written and the value it has.
- [if](expression/if.nxl): the conditional expression.
- [Operators](expression/operator.nxl): operators and precedence.
- [Selecting several fields](expression/select.nxl): read several fields at once.
- [Indexing](expression/index.nxl): take a value by its index.
- [Pipes](expression/pipe.nxl): pass a value down a chain of steps.

**4 Names and patterns**

- [Top-level let](file/top-level-let.nxl): top-level bindings are recursive.
- [Destructuring](expression/destructure.nxl): bind values with a pattern.
- [Defaults](expression/pattern-default.nxl): give a field in a pattern a default.
- [Nested patterns](expression/pattern-nested.nxl): patterns nest and rename.
- [using](expression/using.nxl): bring a scope in explicitly.
- [for](expression/for-value.nxl): generate per element.

**5 Types**

- [Type aliases](file/type-alias.nxl): give a type a name.
- [Builtin types](type/builtin.nxl): the builtin type names.
- [Containers](type/container.nxl): types that hold other types.
- [Record types](type/record.nxl): a type made of fields.
- [Function types](type/function.nxl): the type of a function.
- [Ascription](expression/ascription.nxl): mark a value with its type.
- [Enums](type/enum.nxl): a few values and no others.
- [Variants](type/variant.nxl) and [match](expression/match.nxl): several shapes, branch by shape.
- [Refinements](type/refine.nxl): a type with a condition.
- [Secret](type/secret.nxl): a value that does not reach the product.
- [Interfaces](file/interface.nxl): the operations an implementer provides.

**6 Modules**

The shape:

- [A header with a path](file/module-placed.nxl): where the module sits.
- [A header with no arguments](file/module-bare.nxl): a header that takes nothing.
- [A header at the root](file/module-root.nxl): on the root of the configuration tree.
- [Options](module/options.nxl): declare options.
- [Private options](module/private-options.nxl): options that stay out of the documentation.
- [The shapes of emit](module/emit-forms.nxl): the shapes a write takes.
- [Write paths](module/emit-paths.nxl): where a write lands.
- [@root](module/emit-root.nxl): write back to the root.
- [Dynamic segments](module/emit-dynamic.nxl): a segment computed in the path.
- [Order](module/emit-order.nxl): entries may constrain the order of one another.
- [self](module/self.nxl): read the module's own options.
- [Module asserts](module/module-assert.nxl): one assert for the whole module.
- [Option asserts](module/option-assert.nxl): an assert on one option.
- [A block in statement position](module/block-statement.nxl): a block used as a statement.
- [Reassignment](module/reassignment.nxl): change a name that already exists.
- [if in a module](module/if.nxl): decide by condition whether to write.
- [for in a module](module/for.nxl): write several times per round.
- [imports and mount](module/imports.nxl): bring other modules in.

Abstraction:

- [use](module/use.nxl): use a template.
- [Templates](file/module-template.nxl): a module reusable with arguments.
- [Effect rows](type/effect-row.nxl): a function declares what it does.
- [Generic parameters](type/generic.nxl): write down what you need from another module.
- [implements](file/module-implements.nxl): check that a module meets an interface.
- [Adapters](module/adapter.nxl): implement an interface at some place.

**7 Packages**

- [The package block](package/head.nxl): a package is one block.
- [Top-level fields](package/fields.nxl): the fields at the head of a package block.
- [meta](package/meta.nxl): the metadata of a package.
- [deps](package/deps.nxl): the build dependencies.
- [build](package/build.nxl): attributes on the derivation.
- [phase](package/phase.nxl): change one build phase.
- [Steps within a phase](package/phase-steps.nxl): the steps inside one phase.
- [Patches](package/patches.nxl): patch the source.
- [main](package/main.nxl): the main program of a package.
- [passthru](package/passthru.nxl): attributes meant for consumers.
- [Tests](package/tests.nxl): the tests beside a package.
- [A package as a value](package/value.nxl): write a package where a value goes.
- [Mixins](package/mixin.nxl): a package written as a module.
- [from](package/from.nxl): change a package that already exists.
- [Several package sets](package/second-environment.nxl): take something from another package set.
- [Tracked values](package/track.nxl): version and source.
- [Version from the source](package/track-source.nxl): the version is read out of the source.

**8 flakes**

- [The flake block](flake/declaration.nxl): a whole flake declaration.
- [inputs](flake/inputs.nxl): the inputs a flake reads.
- [env](flake/env.nxl): one package set.
- [export packages](flake/packages.nxl): derive outputs from a directory tree.
- [Slots](flake/slots.nxl): named slots in the outputs.
- [host](flake/nixos.nxl): one NixOS host.
- [home](flake/home.nxl): one user's home.
- [darwin](flake/darwin.nxl): one darwin machine.
