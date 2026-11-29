# examples - 中文

[English](README.md)

NXL 的语言导览：这里的每个文件介绍一个功能，按所属的类别分组。文件开头的注释说明它演示什么。

| 目录 | 层 |
| --- | --- |
| `file/` | 注释、`import`、顶层 `let`、`type` 别名、接口、`module`、模板、`implements` |
| `expression/` | 字面量、记录、列表、lambda、调用、运算符、管道、`if`、`for`、块、`using`、`match`、`quote`、类型归属、索引、模式 |
| `type/` | 内建类型、容器、记录类型、函数类型、效果行、variant、`Secret`、`Static`、精化、`Enum`、泛型 |
| `module/` | 选项、私有选项、断言、`emit` 的形状和路径、`use`、`imports` 与 `mount`、静态与运行时 `if`、重赋值、`for`、适配器内联、偏序列表、`@root`、`self` |
| `package/` | 包块体、`deps`、阶段与步骤、`build`、补丁、`main`、`passthru`、测试、`from` 与 `args`、mixin、版本追踪与 lock、多包集 |
| `flake/` | input、`env`、`export packages`、slot、`host(…)`/`home(…)`/`darwin(…)` 构造器、`flake { }` 块 |

## 如何阅读此导览

阅读文件开头的注释，使用 `nxl compile PATH..` 获得编译产物，`nix eval -f FILE` 或 `nix-instantiate --eval --strict FILE` 检查求值结果。

`flake/` 的文件使用 `nxl flake` 编译为 `flake.nix`，使用 `nix flake show`、`nix eval .#ATTRIBUTE_PATH` 检查求值结果。

### 阅读顺序

**1 入门**

- [注释](file/comments.nxl)：三种注释形式。
- [数字](expression/numbers.nxl)：数字与布尔值的写法。
- [字符串](expression/strings.nxl)：三种字符串形式。
- [文件即值](file/file-value.nxl)：一个文件就是一个值。

**2 文件与路径**

- [引入](file/import.nxl)：读入另一个文件。
- [路径](expression/paths.nxl)：路径的写法。

**3 值语言**

- [记录](expression/record.nxl)：记录的写法。
- [列表](expression/list.nxl)：列表的写法。
- [lambda](expression/lambda.nxl)：函数的写法。
- [调用](expression/call.nxl)：调用与参数。
- [块的值](expression/block-value.nxl)：块的写法与它的值。
- [if](expression/if.nxl)：条件表达式。
- [运算符](expression/operator.nxl)：运算符与优先级。
- [批量选择](expression/select.nxl)：一次读多个字段。
- [下标](expression/index.nxl)：按下标取值。
- [管道](expression/pipe.nxl)：把值沿步骤传下去。

**4 名字与模式**

- [顶层 let](file/top-level-let.nxl)：顶层绑定是递归的。
- [解构](expression/destructure.nxl)：用模式绑定值。
- [默认值](expression/pattern-default.nxl)：给模式里的字段默认值。
- [嵌套模式](expression/pattern-nested.nxl)：模式可以嵌套与改名。
- [using](expression/using.nxl)：显式引入作用域。
- [for](expression/for-value.nxl)：按元素生成。

**5 类型**

- [类型别名](file/type-alias.nxl)：给类型起别名。
- [内建类型](type/builtin.nxl)：内建的类型名。
- [容器](type/container.nxl)：容纳别的类型。
- [记录类型](type/record.nxl)：由字段组成的类型。
- [函数类型](type/function.nxl)：函数的类型。
- [类型归属](expression/ascription.nxl)：给值标上类型。
- [枚举](type/enum.nxl)：有限的几个取值。
- [变体](type/variant.nxl) 与 [match](expression/match.nxl)：几种形态，按形态分支。
- [精化](type/refine.nxl)：带条件的类型。
- [Secret](type/secret.nxl)：不进产物的值。
- [接口](file/interface.nxl)：实现方要提供的操作。

**6 模块**

形状：

- [带路径的头](file/module-placed.nxl)：模块的位置。
- [无参数的头](file/module-bare.nxl)：不收参数的头。
- [树根的头](file/module-root.nxl)：放在配置树根上。
- [选项](module/options.nxl)：声明选项。
- [私有选项](module/private-options.nxl)：不进文档的选项。
- [emit 的形状](module/emit-forms.nxl)：写入的几种形状。
- [写入路径](module/emit-paths.nxl)：写到哪里。
- [@root](module/emit-root.nxl)：写回树根。
- [动态段](module/emit-dynamic.nxl)：路径里算出来的段。
- [编排序](module/emit-order.nxl)：条目可以彼此约束顺序。
- [self](module/self.nxl)：读自己的选项。
- [模块断言](module/module-assert.nxl)：整块模块的断言。
- [选项断言](module/option-assert.nxl)：单个选项的断言。
- [语句位置的块](module/block-statement.nxl)：块当作语句。
- [重赋值](module/reassignment.nxl)：改一个已有的名字。
- [模块里的 if](module/if.nxl)：按条件决定是否写入。
- [模块里的 for](module/for.nxl)：一回写多次。
- [imports 与 mount](module/imports.nxl)：引入别的模块。

抽象：

- [use](module/use.nxl)：使用一个模板。
- [模板](file/module-template.nxl)：可以带参数复用的模块。
- [效果行](type/effect-row.nxl)：函数声明自己做什么。
- [泛型参数](type/generic.nxl)：可以写出对别人的要求。
- [implements](file/module-implements.nxl)：检查一个模块是否符合接口。
- [适配器](module/adapter.nxl)：把接口实现到某个地方。

**7 包**

- [包的块](package/head.nxl)：一个包就是一个块。
- [顶层字段](package/fields.nxl)：包块开头的几个字段。
- [meta](package/meta.nxl)：包的元数据。
- [deps](package/deps.nxl)：构建依赖。
- [build](package/build.nxl)：派生上的属性。
- [phase](package/phase.nxl)：改一个构建阶段。
- [阶段内步骤](package/phase-steps.nxl)：同一阶段里的步骤。
- [补丁](package/patches.nxl)：给源码打补丁。
- [main](package/main.nxl)：包的主程序。
- [passthru](package/passthru.nxl)：给消费者看的属性。
- [测试](package/tests.nxl)：包旁边的测试。
- [包作值](package/value.nxl)：把包写在值的位置。
- [mixin](package/mixin.nxl)：包写成模块。
- [from](package/from.nxl)：改一个已有的包。
- [多包集](package/second-environment.nxl)：从另一套包集取东西。
- [追踪值](package/track.nxl)：版本与来源。
- [从源读版本](package/track-source.nxl)：版本从源码里读。

**8 flake**

- [flake 块](flake/declaration.nxl)：一整份 flake 声明。
- [inputs](flake/inputs.nxl)：flake 读的输入。
- [env](flake/env.nxl)：一套包集。
- [export packages](flake/packages.nxl)：从目录树派生输出。
- [槽位](flake/slots.nxl)：输出里的具名槽。
- [host](flake/nixos.nxl)：一台 NixOS 主机。
- [home](flake/home.nxl)：一个用户的家。
- [darwin](flake/darwin.nxl)：一台 darwin 机器。
