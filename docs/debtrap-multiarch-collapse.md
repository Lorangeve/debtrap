# 多架构三元组目录折叠（beyond debtap）

## 问题

Debian 把库和插件装在 multiarch 三元组目录（`/usr/lib/x86_64-linux-gnu/…`、
`/usr/lib/aarch64-linux-gnu/…`）；Arch 只用 `/usr/lib`——ld.so 不搜三元组路径
（glibc 的 `ld.so.conf.d` 里没有），插件宿主也只认 Arch 路径（fcitx5 只在
`/usr/lib/fcitx5` 找 addon）。debtap 上游（debtap.sh 221–400 行）不做任何三元组
处理（全文 grep 不到 `linux-gnu`），原样保留的转换包在 Arch 上加载不了。

实测案例：WindInput 0.125.0 的 fcitx5 插件装在
`usr/lib/x86_64-linux-gnu/fcitx5/libwindinput.so`，转出来的 Arch 包里 fcitx5
选中即报「清风输入法不可用」（addon .conf 在标准 share 目录能被看到，so 找不到）。

## 规则（2026-10-10 引入）

- **默认折叠**：非 pseudo（`-s`）转换时，检测 `usr/lib/<triplet>/`（含旧式
  `lib/<triplet>/`——它先经既有的 `lib → usr/lib` 移动落到 `usr/lib/<triplet>`，
  故折叠源统一写成 post-move 坐标），追加 Move
  `usr/lib/<triplet>/* → usr/lib/*`，排在 lib 家族移动之后（`apply` 与
  PKGBUILD snippet 都按 moves 顺序执行，两个形态一致）。
- **三元组判定**（结构式，不引正则依赖）：三段 `cpu-linux-abi`，中段恰为
  `linux`，尾段以 `gnu` / `musl` / `uclibc` 开头。覆盖 `x86_64-linux-gnu`、
  `aarch64-linux-gnu`、`arm-linux-gnueabihf`、`x86_64-linux-gnux32`、
  `mips64el-linux-gnuabi64`、`riscv64-linux-musl` 等；`linux-tools` 这类单段
  产品目录不匹配。
- **`--keep-multiarch`**：保留三元组目录，回到与 debtap 逐字节一致的行为。
- **伪 64 位模式（`-s`）永不折叠**：该模式把一切挪进 `usr/lib32` 且上游有精确
  的前插排序（debtap 308–322 行），尾部追加合并会打乱顺序。
- 实现：`debtrap-core/src/layout.rs` 的 `is_multiarch_triplet` /
  `multiarch_moves`（`Move.from` 是 `&'static str`，动态目录名用 `Box::leak`
  换 `'static`——plan 每次转换只跑一次，量级几十字节）。

## 已知边界

- 包内容（脚本/配置）写死三元组绝对路径时，折叠后引用断裂。但这种包不折叠在
  Arch 上同样不可用，折叠只会更好不会更坏。
- 维护脚本（postinst 等）写死三元组路径不在 `scripts.rs` 的重写规则里（debtap
  原文就没有）；WindInput 实测无引用。遇到时先个案处理。

## 验证

`layout.rs` 测试：`triplet_detection`、`multiarch_triplet_collapses_into_usr_lib`
（windinput 形状）、`lib_triplet_subdir_collapses_after_lib_move`（旧式 lib 前缀
先折叠再合并）、`keep_multiarch_leaves_triplet_in_place`、
`pseudo_mode_never_collapses_multiarch`、`multiarch_snippet_matches_move_shape`。
