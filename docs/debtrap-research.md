# debtrap：debtap 的 Rust 重写 —— 调研报告

> 调研对象：[helixarch/debtap](https://github.com/helixarch/debtap) v3.6.3（3511 行纯 bash）
> 结论先行：**完全可行，且有几个 bash 版做不到的实质性改进点。生态无先例，是一次"填空"。**

---

## 1. 可行性判断

debtap 的 3511 行 bash 由两类东西组成，性质完全不同：

| 组成 | 占比（估） | Rust 移植难度 |
|---|---|---|
| **执行胶水**：解包、临时文件流水线、grep/sed/awk 管道编排、打包 | ~40% | 低 —— 重写后大幅简化（可并行、无临时文件） |
| **翻译知识**：依赖名模糊匹配规则、黑名单、版本号清洗 sed 链、FHS 校正规则、维护脚本命令替换表 | ~60% | 中 —— 不是技术难，是**规则忠实度难**，需要逐条翻译成数据+测试 |

技术栈层面 Rust 生态全覆盖（见 §3），没有缺口。**判断：可做。**

## 2. Rust 生态评估（关键 crate 实查，2026-09）

| crate | 版本 | 活跃度 | 用途 |
|---|---|---|---|
| `ar` | 0.9.0 | 2021 年后未更新，但 ar 格式是死的，稳定可用 | 解 .deb 外壳（ar 归档） |
| `tar` | 0.4.46 | 活跃（220M 下载） | 解 data.tar / 生成最终包 |
| `deb822-lossless` | 0.5.18 | 活跃 | 解析 debian/control（deb822 格式） |
| `debian-control` | 0.3.13 | 活跃（同作者系） | control 字段的语义化封装 |
| `goblin` | 0.10.7 | 活跃 | **解析 ELF 的 DT_NEEDED，替代 namcap 子进程**做 so 依赖兜底 |
| `flate2` / `zstd` / `xz2` / `bzip2` | 全部活跃 | — | deb 压缩层全兼容（dpkg 1.21+ 默认 zstd） |
| `ureq` | 3.4.0 | 活跃 | 数据库同步下载（Range 头实现断点续传，对应 curl -C -） |
| `alpm` | 5.0.2 | 活跃，paru 同款，成熟 | *可选*：读本地/同步库。**其实可以不用**（见 §4） |
| `mtree` | 0.5.0 | 2019 年停更、只读 | ❌ 弃用，.MTREE 生成自己写（~150 行，格式固定） |
| `directories` | 6.0.0 | 活跃（2025-01，68M 下载） | **XDG Base Directory 规范解析**：ProjectDirs 一次给出 cache/config/data/state 四目录，自动处理 XDG_*_HOME 环境变量覆盖与缺省值 |
| `bpaf` | 0.9.27 | 活跃（2026-07，7.6M 下载） | **CLI 解析**（用户指定）：parser combinator + derive 两种写法。关键兼容点：**原生组合短旗标**，官方明确 `-a -b -c` ≡ `-abc`（src/params.rs），且对『是开关还是取值』自动消歧义（src/arg.rs）——正合 debtap 的 `-qh`、`-qQ` 旗标风格；自动生成 help/手册页/shell 补全 |
| `anyhow`/`thiserror` + `rayon` | — | — | 错误处理 / 并行 |

## 3. debtap 的数据依赖 —— Rust 版的替代方案（关键设计决策）

debtap 的依赖翻译建立在 5 份数据上，逐项评估：

| debtap 数据源 | 用途 | Rust 版方案 |
|---|---|---|
| Debian sid 的 `Contents-amd64.gz`（main/non-free/contrib） | deb 包名 → 文件路径清单 | 纯文本，直接解析；**不逐行 grep，一次性建索引** |
| Ubuntu 最新稳定版 `Contents-amd64.gz` | 同上 | 同上 |
| `pkgfile` 及其缓存 | Arch 包名 → 文件路径（反查 .so 归属） | **改用 pacman 自带的 `/var/lib/pacman/sync/*.files`**（gzip tar 归档、内容为纯文本，`pacman -Fy` 刷新；用已有的 flate2+tar 解析，零新依赖）。pkgfile v21 是私有二进制格式，不碰 |

> **决策记录：不链接 libalpm**（2026-09-03）。debtrap 需要的 pacman 数据全部是磁盘上的文本（.files/.db/local desc），直接解析即可；alpm crate 的价值区间（事务、锁、依赖求解器）转换器都碰不到，而 alpm-sys 与 libalpm 版本一一对应的绑定会让纯 Rust 二进制的可移植性和跨机编译付出代价。P1+ 若做「依赖已在本机满足则省略」优化，先文本解析 local desc；确有必要再 feature-gate 引入 alpm 后端（读取已隔离在 core::index/store，切换成本约一天）。 |
| AUR `packages.gz` + 虚拟包列表 | 名字模糊匹配的候选集 | 直接下载解析，同 debtap |
| `pacman -Qi base` + `pactree` 生成 base 包清单 | 排除已属于 base 的依赖 | 用 `alpm` crate 或直接读 `/var/lib/pacman` 本地库（文本）自算闭包 |

## 4. 架构设计（workspace：core lib + CLI）

```
debtrans/
├── debtrap-core/          # 纯库，可测试
│   ├── deb/        ar + 压缩层 + data.tar/control.tar 解出
│   ├── control/    deb822 解析 → 结构化 Control 字段
│   ├── dbsync/     Contents-* / *.files / AUR 列表下载、解析、建索引
│   ├── translate/  ★ 依赖翻译引擎（分层策略，规则全部数据化）
│   │     ├─ 黑名单（dpkg/apt/debconf/xlibs/libgl1…）→ TOML 数据文件
│   │     ├─ 版本号清洗（sed 长链 → 规则表 + 单元测试）
│   │     ├─ 文件归属反查（.so 路径 → Arch 包）
│   │     ├─ 名字模糊匹配（lib 前缀/SONAME 剥离 → 变体生成器）
│   │     └─ ELF 兜底（goblin 读 DT_NEEDED，替代 namcap）
│   ├── layout/     FHS 校正（bin/sbin/games→usr/bin 等）
│   ├── store/      ★ XDG 路径层（directories crate）：cache/data/config/state 四类目录，只暴露语义接口（如 store.cache_dir()），路径不散落硬编码
│   └── package/    .PKGINFO / .INSTALL / .MTREE 生成器 + 打包
└── debtrap-cli/           # CLI crate（bpaf；二进制名仍为 debtrap），兼容 debtap 旗标：-u -q -Q -s -w -p -P -o
                           #   互斥组（-q/-Q、-p/-P）用 bpaf 的 guard/Choice 表达，组合短旗标（-qh）原生支持
```

### CLI 设计（bpaf：程序名 + 子命令 + option）

| 子命令 | 功能 | 关键 option |
|---|---|---|
| `debtrap meta <DEB>` | 解析 deb 包元数据：control 全字段、维护脚本、conffiles、data 内容统计 | `--json`（结构化输出，字段顺序保留）、`--list`（附完整文件清单） |
| `debtrap sync` | 下载数据源并构建文件→包索引（对应 debtap -u） | `--only-debian`、`--ubuntu CODENAME`（默认跳过） |
| `debtrap files` | 解析并查询生成的 pkgfile 索引 | `--owner PATH`（路径→包）、`--pkg NAME`（包→路径）、`--stats`、`--json`、`--index FILE`（外部索引，测试用） |
| `debtrap convert <DEB>` | 正式解析：生成 pacman 可安装包 | `-o/--output DIR`、`-q`、`-Q`、`-s`、`-w`、`-p/-P`（对应 debtap 旗标，分阶段实现） |

meta --json 输出 schema：

```json
{
  "path": "hello_2.10-3_amd64.deb",
  "control": { "Package": "hello", "Version": "2.10-3" },
  "maintainer_scripts": ["postinst"],
  "conffiles": [],
  "data": { "files": 12, "dirs": 3, "symlinks": 0, "installed_size": 287 },
  "bundled_tls": [{ "path": "opt/app/lib/libssl.so.1.1", "kind": "openssl" }]
}
```

**相比 bash 版的实质性改进：**

1. **消灭 fakeroot**：bash 版必须 fakeroot 是因为 shell 工具按真实身份写文件；Rust `tar` builder 直接在 header 里写 `uid/gid=0`，打包过程根本不落盘这些元数据。
2. **路径全面遵循 XDG Base Directory 规范**，彻底消灭 root 要求（bash 版 `-u` 要写 `/var/cache/debtap`）。用 `directories` crate 的 ProjectDirs 解析，尊重 $XDG_*_HOME 环境变量覆盖：

   | 路径 | 内容 | 性质 |
   |---|---|---|
   | `$XDG_CACHE_HOME/debtrap`（缺省 ~/.cache/debtrap） | 原始下载物：Contents-*.gz、AUR packages.gz、虚拟包列表 | 可随时丢弃重下 |
   | `$XDG_DATA_HOME/debtrap`（缺省 ~/.local/share/debtrap） | 解析后的文件→包紧凑索引（构建耗时，跨 run 复用） | 持久数据 |
   | `$XDG_CONFIG_HOME/debtrap/config.toml`（缺省 ~/.config/debtrap） | 镜像源、黑名单/翻译规则覆盖、默认旗标 | 用户手工编辑 |
   | `$XDG_STATE_HOME/debtrap`（缺省 ~/.local/state/debtrap） | last-sync 时间戳、同步日志 | 自动管理的状态 |
3. **性能**：bash 版对 Contents 文件反复全量 grep（每条依赖 × 每次变体），Rust 一次性把索引装进内存 + `rayon` 并行，预计快 1–2 个数量级。
4. **可测试**：翻译规则从"散落在 3500 行 sed 里的隐式知识"变成显式规则表 + golden test。
5. **无外部进程依赖**：不再需要 namcap、pkgfile、pactree、fakeroot、curl（dpkg 也不需要，bash 版本来也没用）。

**.MTREE 兼容**：makepkg 的格式固定（`#mtree` 头 + `/set` 指令 + `type,uid,gid,mode,time,size,md5,sha256,link` 关键字），自实现 ~150 行；且 pacman 对缺 .MTREE 的包本来就容忍（仅警告），风险极低。

## 5. 风险清单

| 风险 | 等级 | 对策 |
|---|---|---|
| **翻译启发式忠实度**（最大风险）：60% 的 bash 是经验规则，漏一条就多一个坏依赖 | 高 | golden test：收集 30–50 个有代表性 deb（含 lib32、虚拟包、git 版本号），bash 版与 rust 版 .PKGINFO diff 对拍 |
| GPL 合规：debtap 是 GPL-2.0+，逐字移植其规则文本（黑名单、替换表）构成衍生作品 | 中 | **项目须以 GPL-2.0-or-later 发布**；或在读行为不读代码的前提下 clean-room 重写规则（成本高，不建议） |
| 名字匹配的 bash `rev/cut` 字符手术语义难还原 | 中 | 不还原，用正则重新表达（`^lib(.+?)[0-9.]*$` 等），语义更清晰，配合对拍验证 |
| Ubuntu 最新版探测靠爬 packages.ubuntu.com 页面（bash 版的脆弱点） | 低 | 改用 Ubuntu 的 dists 目录列表或 RSS |
| debtrap ≠ debtap 名字差异 | 无 | 用户明确要求此名，反而避免混淆，可自由改进行为 |

## 6. MVP 路线图

> **状态（2026-09-04）**：P0–P3 全部落地。
> - **P0**：四子命令（meta/sync/files/convert）、deb 解包、control 解析、.PKGINFO/.MTREE、
>   打包（免 fakeroot、uid=0 头部）、XDG 路径。
> - **P1**：依赖翻译引擎完成——静态表（~60 条 + libicuNN/t64）、黑名单（内置 relation 黑名单 +
>   config 扩展）、文件归属反查（Debian Contents 预过滤 + Arch .files 反查 + core/extra/multilib
>   仓库偏好 + 频次共识）、模糊变体（SONAME/lib 前缀/-dev 剥离）、ELF 兜底（goblin 读 DT_NEEDED，
>   反查 Arch 包名）、版本翻译（epoch/dfsg/ubuntu 清洗 + VCS 规则 + >/</= 择一 + -w wipeout）、
>   base 组闭包剔除、自名剔除、hicolor-icon-theme/pythonXY 强制依赖。
> - **P2**：.INSTALL 维护脚本转换（preinst/postinst/prerm/postrm → 安装函数，debhelper 样板剥离、
>   case 分派体提取、噪音行过滤、qt/gtk 桌面钩子、路径重写三架构变体、dpkg→pacman 命令替换）、
>   FHS 校正（layout 模块：bin/sbin/games→usr/bin 等，树内执行 + PKGBUILD 片段双形态，
>   license/copyright 安装行、CARCH 条件块）、conflict/provides/replaces 全字段（.PKGINFO 单数键）。
> - **P3**：PKGBUILD 输出（-p/-P，依赖/提供/冲突/替换/backup 数组、install= 行、.INSTALL 副本）、
>   pseudo-64（-s：i386 限定、lib32- 前缀规则、usr/lib32 布局、脚本路径重写）、wipeout（-w）、
>   交互模式（-q/-Q：Packager、license、.PKGINFO/.INSTALL 编辑器提示；非 TTY 优雅降级）；
>   `--skip` 跳过全部交互提问直接用默认值（= -q + -Q 语义，供脚本/CI 调用）。
> - **数据层**：`debtrap sync` 下载 Debian Contents + AUR 名单 + 虚拟包列表 + meta-release 自动探测
>   最新稳定 Ubuntu；Arch 侧直接解析 /var/lib/pacman（.files 反查索引 + %PROVIDES% + base 闭包）；
>   `$XDG_CONFIG_HOME/debtrap/config.toml` 支持镜像/翻译规则覆盖。ureq 启用 platform-verifier
>   （系统证书库，TUN/MITM 代理环境可用）。
> - **TLS**：捆绑 TLS 检测 + OPENSSLDIR banner 动态判定（High/Ok/Info 三级，Tor 自建 OpenSSL
>   不再误报）。
> - **i18n**：CLI 全部用户可见文案（进度/警告/交互提示/meta 标签）经 rust-i18n 提供
>   en + zh-CN 双语；语言探测顺序 DEBTRAP_LANG > LC_ALL > LC_MESSAGES > LANG（C/POSIX 视为
>   英文，未捆绑语言回退英文，zh* 统一映射 zh-CN）。语言包在 `debtrap-cli/locales/*.yml`
>   （v1 扁平格式，键为点号路径）。`error:` 前缀与 bpaf 生成的 help 文本暂为英文。
>   core 侧不打印（sync 下载进度改为回调，CLI 负责渲染）；写入 .pkg.tar 的 .INSTALL
>   提示文本保持英文（安装者机器的语言与转换机无关）。
> - **验证**：68 单元测试 + 2 golden 端到端测试（`just golden`，`GOLDEN_UPDATE=1` 刷新），
>   `just ci` 全绿；hello 与 z-library 3.2.1 真实包端到端验证。
> - **规则文档**：docs/debtap-rules-sync-flags.md（sync/flags/交互/占位符逐行规格）；
>   FHS/.INSTALL/PKGBUILD 与依赖翻译规则直接从 debtap.sh 提取实现（layout.rs/scripts.rs/
>   translate.rs 注释中带行号）。

- **P0（1–2 天）**：CLI 骨架（bpaf 四子命令：meta/sync/files/convert）+ deb 解包 + control 解析 + .PKGINFO 基本字段 + 打包（依赖字段先留空）→ 产出 `pacman -U` 可装的包。端到端跑通。
- **P1（3–5 天，核心难点）**：依赖翻译引擎四层策略 + 数据同步子命令（`debtrap sync`）+ golden test 基建。**步骤 1 已落地**：`core::translate` 静态名字映射（~60 条可信条目 + libicuNN/t64 规则），`convert` 已把翻译后的 depends 写入 .PKGINFO（约束无条件丢弃，未映射名丢弃并告警，recommends 不合并）；反查/模糊匹配/ELF 兜底待做。
- **P2（2–3 天）**：.INSTALL 转换（自带 TLS 库检测与修复提示已提前落地，见 §8）、FHS 校正、ELF 兜底、conflict/provides/replaces/backup 全字段。
- **P3（2–3 天）**：PKGBUILD 输出（-p/-P）、pseudo-64（-s）、wipeout（-w）、输出目录（-o）。

总体约 **2 周**（业余节奏），核心库预计 3–5k 行 Rust。P0 结束即有可用原型。

## 7. 值不值得做

值得。三个理由：

1. **空白**：搜索未发现任何 Rust（或现代语言）实现的 deb→arch 转换器；现有只有 bash 的 debtap、Perl 的 alien、Ruby 的 fpm。
2. **改进空间真实存在**：免 fakeroot、免 root 缓存、可测、快一个数量级、无子进程依赖——不是为重写而重写。
3. **知识资产可沉淀**：debtap 最有价值的是那 60% 的翻译规则，目前锁在不可测试的 bash 里；数据化之后可以持续迭代（这正是本项目目录名 debtrans 的题中之义）。

## 8. 实测：转换包"没网"的三层根因（2026-09）

> 现象：解析安装（debtap/debtrap 转换 + `pacman -U`）的程序普遍报网络错误。
> 逐层排查结论——第 1 层与安装方式无关；第 2、3 层才是转换器能治的，也是 debtrap 的价值所在。

### 第 1 层：全局代理环境（TUN + Fake-IP），与安装方式无关

- 实测机器：Arch + clash-verge-rev（Mihomo）。TUN 网卡 `Meta` 接管全部流量（策略路由 table 2022 → default via 198.18.0.2），DNS 全部返回 Fake-IP（198.18.0.0/15）。
- P2P/UDP 重的程序（远控、IM、网盘）在此环境是网络问题高发区；**pacman 原生安装的同类程序同样会中**。
- 判别：退出 TUN 后对比；在 mihomo 面板确认目标域名命中 DIRECT 还是代理节点。

### 第 2 层：Debian 构建的自带 TLS 库 × Arch 证书路径断裂（最经典的"没网"根因）

- Debian 的 OpenSSL 编译期 `OPENSSLDIR=/usr/lib/ssl`，Debian 上该目录有 `certs → /etc/ssl/certs` 的符号链接；**Arch 上 /usr/lib/ssl 不存在**（Arch 的 openssl 用 /etc/ssl）。
- deb 自带 Debian 构建 `libssl.so`/`libcrypto.so` 的程序（装在 /opt/<app>/ 下）运行时按编译期路径找根证书 → 找不到 → 所有 HTTPS 报证书错误，表象是"登录不上/网络错误/加载失败"。
- 实测案例：netease-cloud-music 自带整套 NSS（含 nssckbi root store，自带信任库，反而免疫）；zen-browser-bin 自带 libssl3/libnss3（Firefox 系用内置 root store，多数情况没事）；QQ(NT/Electron) 用系统 NSS（依赖翻译正确即可）。
- **反例（z-library 3.2.1）**：网络栈完全内置（捆绑 tor + pluggable transports + 静态 xray），Depends 只有 9 个 GUI/Electron 库；捆绑的 libcrypto 是 Tor Project 自建 OpenSSL 3.5.4（`OPENSSLDIR=/var/tmp/dist/openssl/ssl`，非 Debian /usr/lib/ssl 构建），且 tor 的 TLS 校验用内置权威密钥，不依赖系统信任库 → **bundled_tls 命中 ≠ 必然证书断裂**。该包"断网"主因是其回退代理（tor/xray）与宿主 TUN/Fake-IP 环境的交互，与依赖翻译无关。教训：`.INSTALL` 提示措辞不能断言 Debian 路径；后续可读 libcrypto 的 OPENSSLDIR banner 动态判定严重性（TODO）。
- 修复：`SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt SSL_CERT_DIR=/etc/ssl/certs <app>`。
- **debtrap 对策（已实现）**：`core::tls` 扫描 data.tar 内 `libssl.so*`/`libcrypto.so*`（→ OpenSSL，高危）与 `libnss3.so`/`libssl3.so`/`libsmime3.so` 等（→ NSS，缺 libnssckbi.so 时高危）；`convert` 命中即生成带修复提示的 `.INSTALL`（pacman 安装后向用户显示），`meta` 输出 `bundled_tls` 字段做转换前预检。

### 第 3 层：依赖断供与维护脚本缺失（P1/P2 的意义）

- P0 生成的 `.PKGINFO` depends 为空（转换时已警告）；缺 `libnss3`/`libcurl` 等时程序能启动但全部 HTTPS 挂掉。debtap 的自动翻译也常漏。
- postinst 不执行：setcap、系统服务注册、`update-ca-certificates` 等初始化丢失。

### 排查清单（按序执行）

1. 退出 clash/TUN 对比（第 1 层）。
2. `SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt SSL_CERT_DIR=/etc/ssl/certs <app>`（第 2 层）。
3. `debtrap meta --json <deb>` 看 `bundled_tls`；`ldd <主程序>` 看是否用了自带 libssl/libnss。
4. `strace -f -e trace=connect,openat <app>` 看卡在 DNS、connect 还是证书文件。
5. mihomo 面板看进程/域名命中规则。
