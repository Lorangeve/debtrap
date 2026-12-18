# debtap v3.6.3 规格提炼：`-u` 数据库同步、`-s/-w/-q/-Q` 旗标与 PKGBUILD source/sha512 占位

> 源文件：`debtap.sh`（3511 行，bash）。所有行号均指该文件。命令与文案一律照抄原文（包括其中的空格、大小写与正则转义写法），可直接翻译成 Rust。
> 相关旗标解析统一在 30–63 行：每个旗标用形如 `[[ "$i" =~ ^-([huqQswpPv]*)s([huqQswpPv]*)$ ]] || [[ "$i" =~ ^--pseudo$ ]]` 的正则识别（允许组合短旗标），并设置变量 `pseudo=set` 等（45–47 行为 `-s`；39–44 行为 `-q`/`-Q`；48–50 行为 `-w`）。

---

## 1. `-u`（`--update`）数据库同步（84–145 行）

### 1.1 前置条件与总体流程

- 必须以 root 运行（85–86 行）：
  ```bash
  if [[ $EUID != 0 ]]; then
      echo -e "${red}Error: You must run this command with root privileges${NC}"; exit 1
  ```
- 建缓存目录（88–89 行）：
  ```bash
  mkdir -p /var/cache/debtap 2> /dev/null
  chmod 755 /var/cache/debtap
  ```
- 步骤顺序（每步开头打印 `${lightgreen}==>${NC} ${bold}<步骤名>${normal}`）：
  1. `pkgfile -u` 同步 pkgfile 数据库（90–93 行）。失败 → 打印 `Synchronization failed. Exiting...`（red）并 `exit 1`。
  2. `Synchronizing debtap database...`（95 行）：下载 Debian/Ubuntu Contents。
  3. `Downloading latest virtual packages list...`（119 行）。
  4. `Downloading latest AUR packages list...`（127 行）。
  5. `Generating extended base group packages list...`（133 行）。
  6. 全部成功后（140 行）：打印 `All steps successfully completed!` 并 `exit 0`。

### 1.2 目标架构检测（96–102 行）

```bash
if [[ "$(uname -m)" == "i686" ]] || [[ "$(uname -m)" == "x86_64" ]]; then
    _arch=amd64
elif [[ "$(uname -m)" == "armv7l" ]] || [[ "$(uname -m)" == "armv7h" ]]; then
    _arch=armhf
elif [[ "$(uname -m)" == "aarch64" ]]; then
    _arch=arm64
fi
```
硬编码映射：`i686|x86_64 → amd64`、`armv7l|armv7h → armhf`、`aarch64 → arm64`。**无 else 分支**：其它 `uname -m` 值会使 `_arch` 为空（后续 URL 变成 `Contents-.gz`）。

### 1.3 Ubuntu 最新稳定版探测（103 行，单行管道）

```bash
ubuntu_latest_stable_version=$(curl -k -s https://packages.ubuntu.com | grep option | gawk -F '=' '{print $2}' | gawk '{print $1}' | grep -v option | tac | sed -n 3'{p;q;}' | sed s'/\("\|-updated\|-backports\)//g')
```
语义分解（忠实于管道）：
1. `curl -k -s https://packages.ubuntu.com`：拉取首页 HTML（`-k` 忽略证书）。
2. `grep option`：只保留含 `option` 的行（发行版下拉框的 `<option>`）。
3. `gawk -F '=' '{print $2}'`：按 `=` 分割取第 2 字段。
4. `gawk '{print $1}'`：取第一个空白分隔词。
5. `grep -v option`：剔除仍含 `option` 的行。
6. `tac`：反转行序。
7. `sed -n 3'{p;q;}'`：取反转后的第 3 行（即原序倒数第 3 个选项）。
8. `sed s'/\("\|-updated\|-backports\)//g'`：删除 `"`、`-updated`、`-backports` 字样。

结果形如 `noble` / `plucky` 等（`-updated`/`-backports` 变体被归一化）。

### 1.4 下载清单（104–115 行）

所有 curl 公共旗标：`-k`（忽略 TLS 证书）、`-C -`（断点续传）、`-f`（HTTP ≥400 时失败）；输出重定向用 `>`（截断目标文件）。下载后一律 `gzip -df`（解压并删除 `.gz`）。

| # | 行号 | URL（原文） | 落盘文件（解压后） |
|---|------|-------------|---------------------|
| 1 | 104–105 | `http://ftp.debian.org/debian/dists/sid/main/Contents-$_arch.gz` | `/var/cache/debtap/debian-main-packages-files` |
| 2 | 106–107 | `http://ftp.debian.org/debian/dists/sid/non-free/Contents-$_arch.gz` | `/var/cache/debtap/debian-non-free-packages-files` |
| 3 | 108–109 | `http://ftp.debian.org/debian/dists/sid/contrib/Contents-$_arch.gz` | `/var/cache/debtap/debian-contrib-packages-files` |
| 4 | 110–115 | `$_arch == amd64` 时：`http://archive.ubuntu.com/ubuntu/dists/$ubuntu_latest_stable_version/Contents-$_arch.gz`；否则：`http://ports.ubuntu.com/ubuntu-ports/dists/$ubuntu_latest_stable_version/Contents-$_arch.gz` | `/var/cache/debtap/ubuntu-packages-files` |

即 Debian 固定取 **sid**（unstable）的 **main、non-free、contrib** 三个区；Ubuntu 取“最新稳定版” suite 的 Contents（amd64 走 archive.ubuntu.com，其它架构走 ports.ubuntu.com）。

原文命令（104–115 行）：
```bash
curl -k -C - -f http://ftp.debian.org/debian/dists/sid/main/Contents-$_arch.gz > /var/cache/debtap/debian-main-packages-files.gz
gzip -df /var/cache/debtap/debian-main-packages-files.gz
curl -k -C - -f http://ftp.debian.org/debian/dists/sid/non-free/Contents-$_arch.gz > /var/cache/debtap/debian-non-free-packages-files.gz
gzip -df /var/cache/debtap/debian-non-free-packages-files.gz
curl -k -C - -f http://ftp.debian.org/debian/dists/sid/contrib/Contents-$_arch.gz > /var/cache/debtap/debian-contrib-packages-files.gz
gzip -df /var/cache/debtap/debian-contrib-packages-files.gz
if [[ $_arch == amd64 ]]; then
    curl -k -C - -f http://archive.ubuntu.com/ubuntu/dists/$ubuntu_latest_stable_version/Contents-$_arch.gz > /var/cache/debtap/ubuntu-packages-files.gz
else
    curl -k -C - -f http://ports.ubuntu.com/ubuntu-ports/dists/$ubuntu_latest_stable_version/Contents-$_arch.gz > /var/cache/debtap/ubuntu-packages-files.gz
fi
gzip -df /var/cache/debtap/ubuntu-packages-files.gz
```

错误处理怪癖（116–118 行）：`$?` 检查的只是**最后一个 `gzip -df`**（Ubuntu 那个）的退出码，失败 → `Synchronization failed. Exiting...` + `exit 1`；前面 3 个 Debian 下载的 curl/gzip 失败没有单独检查（会静默产生残缺文件）。Rust 重写时应视为"每步都应检查"，但需知道原行为。

### 1.5 虚拟包列表（119–125 行）

```bash
curl -k -L https://github.com/helixarch/virtual-packages-list-generator/archive/master.tar.gz > /var/cache/debtap/master.tar.gz
tar xfz /var/cache/debtap/master.tar.gz -C /var/cache/debtap
mv /var/cache/debtap/virtual-packages-list-generator-master/virtual-packages /var/cache/debtap
rm -rf /var/cache/debtap/master.tar.gz /var/cache/debtap/virtual-packages-list-generator-master
```
- URL 原文：`https://github.com/helixarch/virtual-packages-list-generator/archive/master.tar.gz`（`-k -L` 跟随重定向）。
- 最终产物：`/var/cache/debtap/virtual-packages`（一个纯文本包名列表，来自 tar 包内 `virtual-packages-list-generator-master/virtual-packages`）。
- 失败 → `Downloading failed. Exiting...`（red）+ `exit 1`（124–125 行）。

### 1.6 AUR 包名列表（127–131 行）

```bash
curl -k -C - -f https://aur.archlinux.org/packages.gz > /var/cache/debtap/aur-packages.gz
gzip -df /var/cache/debtap/aur-packages.gz
```
- 产物：`/var/cache/debtap/aur-packages`（每行一个 AUR 包名的纯文本列表）。
- 失败 → `Downloading failed. Exiting...` + `exit 1`。

### 1.7 扩展 base 组包列表（133–139 行）

```bash
rm -rf /var/cache/debtap/extended-base-packages-list
for i in $(pacman -Qi base 2> /dev/null | grep ^Depends | cut -d: -f2); do echo "$i" >> /var/cache/debtap/base-packages; done
for i in $(cat /var/cache/debtap/base-packages); do pactree -lu "$i" >> /var/cache/debtap/extended-base-packages-list-temp; done
sort -u /var/cache/debtap/extended-base-packages-list-temp > /var/cache/debtap/extended-base-packages-list; echo >> /var/cache/debtap/extended-base-packages-list
rm -rf /var/cache/debtap/base-packages /var/cache/debtap/extended-base-packages-list-temp
chmod 644 /var/cache/debtap/*
```
生成方式：取 `pacman -Qi base` 的 `Depends` 行（`cut -d: -f2` 按冒号切第 2 字段，含前导空格），对每个依赖跑 `pactree -lu`（列出完整递归依赖树，`-l` 不去重、`-u` 平铺），汇总 `sort -u` 去重，**最后追加一个空行**（`echo >>`）。产物 `/var/cache/debtap/extended-base-packages-list`。最后 `chmod 644 /var/cache/debtap/*` 把所有缓存文件改为 644。

### 1.8 转换前的数据库存在性预检（154–160 行）

```bash
if [[ ! $(ls /var/cache/pkgfile | grep -E '*.files?(.[[:digit:]]{3})' 2> /dev/null) ]] || [[ ! $(ls /var/cache/debtap/*-packages-files 2> /dev/null) ]] || [[ ! -e /var/cache/debtap/extended-base-packages-list ]] || [[ ! -e /var/cache/debtap/aur-packages ]] || [[ ! -e /var/cache/debtap/virtual-packages ]]; then
```
五个条件任一不满足即报错退出（`exit 1`）：
- 非 pseudo（156 行）：`Error: You must run at least once "debtap -u" with root privileges (preferably recently), before running this script`
- pseudo（158 行）：`Error: You must enable a multilib repository, synchronize pacman database and then run at least once "debtap -u" with root privileges (preferably recently), before running this script`

### 1.9 每种数据在转换阶段的消费方式（解析规则）

Contents 文件格式为 `<文件路径>␣␣<包名1,包名2,...>`；脚本只使用其路径列：

- **Debian 三个 Contents**（569 行，第一种翻译方法；三种文件同时 grep）：
  ```bash
  grep "/$debian_package_name$" /var/cache/debtap/debian-main-packages-files /var/cache/debtap/debian-non-free-packages-files /var/cache/debtap/debian-contrib-packages-files | grep 'bin\|opt\|\.so' | gawk '{print $1}' | sed s'/\// /g' | gawk '{print $NF}'
  ```
  即：路径以 `/名称` 结尾 → 过滤含 `bin`、`opt` 或 `.so` 的路径 → 取路径列 → 按斜杠拆分取最后一段（可执行/库文件名）。
- **Ubuntu Contents**（638 行，第二种翻译方法，仅对第一种方法未翻译的名字）：同样的过滤链，但只查 `/var/cache/debtap/ubuntu-packages-files`。
- **pkgfile 数据库**（通过 `pkgfile` 命令消费；576、645、2795 行）：`for k in $(pkgfile $j)` 输出形如 `repo/name-version` 的行（如 `extra/foo 1.0-2`、`multilib/lib32-foo …`）；后续用 `gawk -F / '{print $2}'` 取包名段；多候选时统计出现次数、优先 `core(-testing)?/|extra(-testing)?/|multilib(-testing)?/` 仓库（597–601、666–670、2798–2802 行）。
- **virtual-packages 与 aur-packages**（714–759 行及 761–871 行的几十个重复模式、2823 行附近）：第三种（模糊）翻译方法的**精确名候选集**，模式恒为 `grep -q "^$候选名$" resultN /var/cache/debtap/virtual-packages /var/cache/debtap/aur-packages`（与 `pacman -Ssq` 的结果文件一起 grep），命中则把候选名写入 `matches`。
- **aur-packages 的 multilib 检查**（2781–2782 行，pseudo 专用，见 §2）。
- **extended-base-packages-list**（2807 行）：`grep -q "^$name$" /var/cache/debtap/extended-base-packages-list` —— 命中者从必选依赖（depend）中剔除（"在 base 组内的包不写依赖"）。

---

## 2. `-s`（`--pseudo`）伪 64 位包：全脚本影响清单

`-s` 的全部判定分支共 19 处（grep `pseudo`）：行 45–46（解析）、77、81、146–147（帮助/报错文案）、155、195（注释）、205、282、351、406、492、2723、2773、2940、3180、3390、3400。以下按执行顺序展开。

### 2.1 运行前检查

- **multilib 仓库必须存在**（77–79 行）：
  ```bash
  if [[ $pseudo == set ]] && [[ ! -e /var/lib/pacman/sync/multilib.db ]] && [[ ! -e /var/lib/pacman/sync/multilib-testing.db ]]; then
      echo -e "${red}Error: You are either running non-x86_64 Arch Linux, or you haven't enabled multilib repository. If you are running x86_64 Arch Linux, you must enable a multilib repository and then synchronize pacman database${NC}"; exit 1
  fi
  ```
- 数据库缺失时错误文案不同（154–160 行，见 §1.8）。
- **架构校验**（205–209 行）：解出 control 后立刻检查
  ```bash
  if [[ $pseudo == set ]] && [[ $(grep ^Architecture: control | grep -q i386; echo $?) != 0 ]]; then
      echo -e "${red}Error: Invalid package architecture. Removing extracted package data and exiting...${NC}"
      rm -rf "$working_directory"
      exit 1
  fi
  ```
  即 **只有 `Architecture:` 含 `i386` 的 deb 才允许 `-s`**（校验失败清空工作目录退出）。

### 2.2 数据文件目录重排（伪 64 化的核心：所有库集中进 `usr/lib32`）

实际文件系统操作（351–390 行；`-p/-P` 时同一逻辑会镜像成 PKGBUILD 安装命令，见下）：

非 pseudo（351–376 行）与 pseudo（377–390 行）对照：

| 条件（存在该目录） | 非 pseudo 行为 | pseudo 行为 |
|---|---|---|
| `lib` | → `usr/lib`（353 行） | → `usr/lib32`（379 行） |
| `lib32` | control 是 i386 → `usr/lib`；否则 → `usr/lib32`（355–360 行） | → `usr/lib32`（381–382 行） |
| `lib64` | → `usr/lib`（362–363 行） | （不处理） |
| `usr/lib` | （不动） | → `usr/lib32`（**usr/lib 被清空删除**，384–386 行） |
| `usr/lib32` | control 是 i386 → `usr/lib`（365–366 行） | （已是目标） |
| `usr/lib64` | → `usr/lib`（368–369 行） | （不处理） |
| `usr/local/lib` | （不动） | → `usr/local/lib32`（387–388 行） |
| `usr/local/lib32` | control 是 i386 → `usr/local/lib`（371–372 行） | （已是目标） |
| `usr/local/lib64` | → `usr/local/lib`（374–375 行） | （不处理） |

（所有移动都伴随 `mkdir -p` 目标目录 + `rm -rf` 源目录；命令原文如 `mkdir -p usr/lib32 2> /dev/null; mv lib/* usr/lib32; rm -rf lib`。）

`-p/-P` 模式下同样的规则写进 `pkgbuildinstallations32` / `pkgbuildinstallations64` 两个命令文件（282–322 行）。pseudo 分支（308–322 行）细节：
- `lib` 存在：先用 `tac` 技巧把 `mkdir -p usr/lib 2> /dev/null; mv lib/* usr/lib; rm -rf lib` **前插**到 `pkgbuildinstallations32`（310 行），同时把 `mkdir -p usr/lib32 2> /dev/null; mv lib/* usr/lib32; rm -rf lib` 追加到 `pkgbuildinstallations64`（311 行）；
- `lib32` → 64 文件：`mkdir -p usr/lib32 2> /dev/null; mv lib32/* usr/lib32; rm -rf lib32`（314 行）；
- `usr/lib` → 64 文件：`mkdir usr/lib32 2> /dev/null; mv usr/lib/* usr/lib32; rm -rf usr/lib`（317 行）；
- `usr/local/lib` → 64 文件：`mkdir usr/local/lib32 2> /dev/null; mv usr/local/lib/* usr/local/lib32; rm -rf usr/local/lib`（320 行）。

（bin/sbin/games 的归并到 `usr/bin` 的规则与 pseudo 无关，两种模式相同：325–345 行实际执行、240–281 行写入 pkgbuildinstallations1。）

### 2.3 `.PKGINFO` 字段差异

- **pkgname（406–422 行）**：加 `lib32-` 前缀的条件是**两个**：
  ```bash
  if [[ $pseudo == set ]] && [[ $(ls -A usr/lib32 2> /dev/null) ]] && [[ ! $(ls -A usr/bin 2> /dev/null) ]]; then
  ```
  即 pseudo 且 `usr/lib32` 非空 **且 `usr/bin` 为空**（纯库包）才加前缀；否则走普通分支。前缀写法（409/413/417/421 行，以 409 为例）：
  ```bash
  echo "pkgname = lib32-$(grep -i ^Package: control | gawk -F : '{print $2}' | sed s'/^ //' | tr '[:upper:]' '[:lower:]')"-$i | sed s"/-$i-$i$/-$i/" | sed s'/--/-/g' > .PKGINFO
  ```
  VCS 后缀规则与普通模式相同：`Package` 名转小写后，若 `Version` 含 `git|bzr|darcs|hg` → 追加 `-$i`（重复则去重）；含 `svn` → `-svn`；含 `cvs/CVS` → `-cvs`；全 `--` 归一为 `-`。
  ⚠ 差异点：普通分支在无 VCS 标记时还有 `sed s'/demo$/-demo/' | sed s'/trial$/-trial/'`（438 行），**pseudo 分支（421 行）没有 demo/trial 规则**。
- **pkgver**：`-s` **不影响**（443–464 行两个分支共用）。
- **arch（492–496 行）**：
  ```bash
  else
      echo "arch = x86_64" >> .PKGINFO
  fi
  ```
  pseudo 恒写 `arch = x86_64`。非 pseudo 才做映射：`i386→i686、amd64→x86_64、armhf→armv7h、arm64→aarch64、all→any`（493 行）。
- 其余字段（pkgdesc/url/builddate/packager/license/size）与 `-s` 无关（467–561 行）。

### 2.4 依赖名翻译中的 pseudo 分支（packages-names-translator 函数内）

- **规范化（两种模式都执行）**（609、678 行）：pkgfile 候选名统一执行
  ```bash
  sed s'/=/ = /g' | sed s'/>/ > /g' | sed s'/</ < /g' | sed s'/>  =/>=/g' | sed s'/<  =/<=/g' | sed s'/^lib32-\|-multilib$//g'
  ```
  即把版本约束空格化，并**剥掉候选名开头的 `lib32-` 前缀与结尾的 `-multilib` 后缀**（普通模式也剥，pseudo 模式靠后述规则再加回）。
- **固定映射替换（2723–2738 行）**：普通模式 → pseudo 模式的对应输出：
  | 输入（tempfile02 中的行） | 普通模式输出 | pseudo 模式输出 |
  |---|---|---|
  | `^xlibs$` / `^xlibs ` | `libx11` | `lib32-libx11` |
  | `^libgl1$` / `^libgl1 ` | `libgl` | `lib32-libgl` |
  | `^libglu1$` / `^libglu1 ` | `glu` | `lib32-glu` |
  | `^libpango…`（带可选约束） | `pango…` | `lib32-pango…` |
  | `^libpangomm…` | `pangomm…` | `lib32-pangomm…` |
  | `^libcupsys2…` | `libcups…` | `lib32-libcups…` |
  | `^jackd[0-9]*$` / `^jackd-[0-9]* `（多候选取 `sort -uV \| tail -1`） | `jack\1…` | `lib32-jack\1…` |
- **multilib 前缀加回规则（2773–2785 行，仅 pseudo）**：对每条已翻译依赖行，取其第一字段 `i`：
  ```bash
  pacman -Ssq "lib32-$i" > result
  grep -q "^lib32-$i$" result /var/cache/debtap/aur-packages && echo "$line" | sed s"/^$i/lib32-$i/" >> tempfile17
  grep -q "^lib32-$i$" result /var/cache/debtap/aur-packages || echo "$line" >> tempfile17
  ```
  即：仅当 `pacman -Ssq "lib32-$i"` 的结果或 AUR 列表里**精确存在 `lib32-$i`** 时，把行首 `$i` 替换为 `lib32-$i`；否则保持原名。
- **自身名排除（2822–2827 行）**：候选名在与本包 pkgname 比较前先 `sed s'/^lib32-\|-multilib$//'` 剥前缀（2823 行），防止伪 64 包把自己列为依赖。

### 2.5 `backup` 字段路径重写（2937–2948 行）

conffiles 生成 backup 时，路径映射在三种分支下不同（`sed` 原文照抄，顺序即执行顺序）：

- 非 pseudo 且 control 是 i386（2942 行）：
  ```
  ^bin/→usr/bin/  ^sbin/→usr/bin/  ^usr/sbin/→usr/bin/  ^usr/games/→usr/bin/  ^lib/→usr/lib/  ^lib32/→usr/lib/  ^usr/lib32/→usr/lib/  ^usr/local/sbin/→usr/bin/  ^usr/local/games/→usr/bin/  ^usr/local/lib32/→usr/lib/  ^usr/local/→usr/
  ```
- 非 pseudo 且非 i386（2944 行）：
  ```
  ^bin/→usr/bin/  ^sbin/→usr/bin/  ^usr/sbin/→usr/bin/  ^usr/games/→usr/bin/  ^lib/→usr/lib/  ^lib32/→usr/lib32/  ^lib64/→usr/lib/  ^usr/lib64/→usr/lib/  ^usr/local/sbin/→usr/bin/  ^usr/local/games/→usr/bin/  ^usr/local/lib64/→usr/lib/  ^usr/local/→usr/
  ```
- **pseudo（2947 行）**：
  ```
  ^bin/→usr/bin/  ^sbin/→usr/bin/  ^usr/sbin/→usr/bin/  ^usr/games/→usr/bin/  ^lib/→usr/lib32/  ^lib32/→usr/lib32/  ^usr/lib/→usr/lib32/  ^usr/local/sbin/→usr/bin/  ^usr/local/games/→usr/bin/  ^usr/local/lib/→usr/lib32/  ^usr/local/→usr/
  ```
  （sed 原文：`sed -i -e s'/^bin\//usr\/bin\//g' -e s'/^sbin\//usr\/bin\//g' -e s'/^usr\/sbin\//usr\/bin\//g' -e s'/^usr\/games\//usr\/bin\//g' -e s'/^lib\//usr\/lib32\//g' -e s'/^lib32\//usr\/lib32\//g' -e s'/^usr\/lib\//usr\/lib32\//g' -e s'/^usr\/local\/sbin\//usr\/bin\//g' -e s'/^usr\/local\/games\//usr\/bin\//g' -e s'/^usr\/local\/lib\//usr\/lib32\//g' -e s'/^usr\/local\//usr\//g' tempfile`）

### 2.6 `.INSTALL`（维护脚本）路径重写（3180–3202 行）

对拼装好的 tempfile2（preinst/postinst/prerm/postrm 合并体），pseudo 分支（3197–3202 行）以 **6 种上下文形式**执行同一套映射；上下文前缀分别为：`␣`（空格）、`=`、`>`、`<`、`"`、`'`。映射集合（以前缀 `␣` 为例，3197 行）：

```
␣/bin/→␣/usr/bin/   ␣/sbin/→␣/usr/bin/   ␣/usr/sbin/→␣/usr/bin/   ␣/usr/games/→␣/usr/bin/
␣/lib/→␣/usr/lib32/ ␣/lib32/→␣/usr/lib32/ ␣/usr/lib/→␣/usr/lib32/
␣/usr/local/sbin/→␣/usr/bin/  ␣/usr/local/games/→␣/usr/bin/  ␣/usr/local/lib/→␣/usr/lib32/
␣/usr/local/→␣/usr/
```

（非 pseudo 时按 control 架构分 i386/非 i386 两套：i386 套把 `lib32`、`usr/lib32` 归入 `usr/lib` 且**不处理 lib64**（3182–3187 行）；非 i386 套保留 `lib32→usr/lib32` 并额外把 `lib64、usr/lib64、usr/local/lib64` 归入 `usr/lib`（3189–3194 行）。pseudo 套则把 `lib、lib32、usr/lib` 全部归入 `usr/lib32`，无 lib64 规则。）

### 2.7 PKGBUILD 与最终产物中的 `-s` 影响

- **arch 行**（3310–3322 行）：pkgname 以 `lib32-` 开头或以 `-multilib` 结尾 → 恒 `arch=('x86_64')`（3321 行）；否则按 `.PKGINFO` arch 分派（i686/x86_64 → `arch=('i686' 'x86_64')`；armv7l → `('armv7l')`；aarch64 → `('aarch64')`；any → `('any')`）。pseudo 包（若未获得 lib32- 前缀且 arch=x86_64）会落入 `arch=('i686' 'x86_64')`。
- **depends/optdepends/provides/conflicts/replaces/backup 的双架构变体**（3326–3385 行）：只有当 pkgname **不是** `lib32-*`/`*-multilib` 且剥离 `^lib32-|-multilib$` 前后集合不同、且 arch 是 i686/x86_64 时，才生成 `depends_i686=`（剥离 lib32 前缀后的集合）+ `depends_x86_64=`（原集合）等成对变量；pseudo 的 lib32 包名走 else 分支输出普通 `depends=(...)` 等单变量。backup 的比较基准是 `sed s'/^usr\/lib32\//usr\/lib\//g'`（3377 行）。
- **source / sha512sums 占位**（3390–3412 行）：见 §5。
- **最终包名**（3263 行）：`$(grep '^pkgname =' .PKGINFO)-$(grep '^pkgver =' .PKGINFO)-$(grep '^arch =' .PKGINFO).pkg.tar` → zstd。pseudo 产物形如 `lib32-foo-1.0-1-x86_64.pkg.tar.zst`（前提是拿到了 lib32- 前缀）。

### 2.8 硬编码清单速查（`-s`）

- 目录重排目标：`usr/lib32`（lib、lib32、usr/lib）与 `usr/local/lib32`（usr/local/lib）；伪 64 模式无 lib64 处理。
- pkgname 前缀：`lib32-`；触发条件：pseudo ∧ `usr/lib32` 非空 ∧ `usr/bin` 为空。
- arch 字段：恒 `x86_64`；PKGBUILD arch：`('x86_64')`（lib32 包名时）。
- 依赖固定映射：`lib32-libx11`、`lib32-libgl`、`lib32-glu`、`lib32-pango`、`lib32-pangomm`、`lib32-libcups`、`lib32-jack*`。
- 路径重写规则集（backup 与 .INSTALL 共用语义）：`lib*→usr/lib32`、`usr/lib→usr/lib32`、`usr/local/lib→usr/local/lib32`、`bin/sbin/usr/sbin/usr/games/usr/local/{sbin,games}→usr/bin`、`usr/local/lib→usr/lib32`、`usr/local→usr`。
- 校验 URL/文件：`/var/lib/pacman/sync/multilib.db` 或 `multilib-testing.db`；control `Architecture:` 必须 `i386`。

---

## 3. `-w`（`--wipeout`）版本约束擦除

帮助文案（81、147 行）：`-w  --wipeout     Wipeout versions from all dependencies, conflicts etc.`

### 3.1 机制：跳过"选版本"阶段

- 翻译完成后（2829 行）`touch tempfile24`。**只有 `wipeout != set` 时**（2830 行）才执行把每包多条候选收敛为"名字 + 约束"的算法并填充 tempfile24（2831–2867 行）；`-w` 时该块整体跳过，tempfile24 保持为空。
- 名字-only 列表 tempfile20（2820–2827 行）**无论如何都会构建**：来自全部已翻译名字（tempfile19），并剔除与本包自身名（含 `-svn/-git/-cvs/-bzr/-darcs/-hg` 变体、剥 `^lib32-|-multilib$` 后）相同的条目。
- 各字段写出时在 tempfile24（带约束）与 tempfile20（仅名字）之间二选一（见 3.3）。

### 3.2 被 `-w` 跳过的版本选择算法（2830–2867 行，`-w` 关闭时才跑）

1. **分选**（2832–2840 行）：每包一个 `$i-tempfile21`；若整文件不含 `=`、`>`、`<`，原样拷入 `$i-tempfile23`；否则对每行取 `gawk '{print $3}' | sed -e s'/\.[a-z]/ /g' -e s'/[a-z]/ /g' | gawk '{print $1}'`（剥掉版本串中的字母段）得纯数字版本头，写入 `$i-tempfile22`。
2. **版本排序分桶**（2843–2851 行）：对 tempfile22 中 `sort -uV` 的每个版本 `l`，把 tempfile21 中匹配 `$l[a-z]+`（`sort -V` 排序）、`$l$`、`$l\.[a-z]+`（`sort -V`）的行依序并入 tempfile23。
3. **逐包择一**（2854–2867 行，输出压掉空格 `sed s'/ //g'`）：
   - 无 `=`、`>`、`<`：原样输出；
   - 只有 `=`：`grep "=" $i | tail -1`（**取最后一条**）；
   - 只有 `>`：`grep ">" $i | tail -1`（最后一条）；
   - 只有 `<`：`grep "<" $i | head -1`（**取第一条**）；
   - 同时有 `>` 与 `<`：`>` 取最后一条 **且** `<` 取第一条，两条都输出（生成区间约束）。

### 3.3 各字段的 wipeout 行为（确切条件）

| 字段（.PKGINFO 键） | 行号 | 非 `-w` 输出 | `-w` 输出 |
|---|---|---|---|
| `replaces` | 2884–2888 | `replaces = $i`，$i 来自 `sort -u tempfile24`（带约束） | `replaces = $i`，$i 来自 `sort -u tempfile20`（仅名字） |
| `conflict` | 2906–2910 | 同上（tempfile24） | 同上（tempfile20） |
| `provides` | 2928–2932 | 条件为 `wipeout != set && pkgbuild != set && Pkgbuild != set` 才用 tempfile24；**只要开了 `-p/-P`（即使没开 `-w`）也退化为 tempfile20** | tempfile20 |
| `depend` | 2972–2976 | tempfile24 | tempfile20 |
| `optdepend` | 2994–3007 | tempfile24，先取 `sed s'/=\|>\|</ /' | gawk '{print $1}'` 得 $j，再确认 `.PKGINFO` 中不存在 `^depend = $j$` 或 `^depend = $j[=|>|<]` 才写 `optdepend = $i` | tempfile20，直接用名字 $i 做同样的去重检查后写 `optdepend = $i` |

- `-w` **不影响**：pkgname/pkgver/arch/backup/license/packager/url/size 等字段，也不影响路径重写。
- 注意 `.PKGINFO` 键名是单数形式：`replaces`、`conflict`、`provides`、`depend`、`optdepend`、`backup`。

---

## 4. `-q`（`--quiet`）与 `-Q`（`--Quiet`）：全部交互问题

语义（81 行帮助原文）：
```
-q  --quiet       Bypass all questions, except for editing metadata file(s)
-Q  --Quiet       Bypass all questions (not recommended)
```
全脚本只有 4 处与交互相关：481、547、3215、3295（grep `quiet|Quiet` 的全部分支）。**没有其它 read 提示**（全部 `read` 位置：487、551、3218、3227、3234、3243）。

### 4.1 问题 1：Packager 名（.PKGINFO `packager` 字段，480–489 行）

- 触发条件：`quiet == set || Quiet == set` 都**不问**。
- 静默分支：写 `packager = Unknown Packager`（482 行）。
- 交互分支（484–488 行）：
  ```bash
  source /usr/share/makepkg/util/config.sh
  load_makepkg_config
  echo -e "\n${lightblue}::${NC} Enter Packager name (can be left blank):"
  read -e -i "${PACKAGER}" packager_name
  echo "packager = $packager_name" >> .PKGINFO
  ```
  文案：`:: Enter Packager name (can be left blank):`；**默认值**来自 makepkg 配置的 `PACKAGER`（`read -e -i` 预填，可直接回车采用）；留空则写 `packager = `（空值）。

### 4.2 问题 2：License（.PKGINFO `license` 字段，546–561 行）

- 触发条件：`quiet == set || Quiet == set` 都不问。
- 静默分支：写 `license = custom`（548 行）。
- 交互分支（550–560 行）：
  ```bash
  echo -e "\n${lightblue}::${NC} Enter package license (can be left blank, you can enter multiple licenses comma separated):"
  read package_license
  for i in $(echo "$package_license" | sed -e s'/ /__/g' -e s'/,/ /g'); do license+=($i); done
  for (( i=0; i<${#license[@]}; i=i+1 )); do license[$i]=$(echo ${license[$i]} | sed s'/__/ /g'); done
  printf '%s\n' "${license[@]}" | while read line; do echo "license = $line" >> .PKGINFO; done
  ```
  文案：`:: Enter package license (can be left blank, you can enter multiple licenses comma separated):`；无默认值。解析规则：**空格用 `__` 占位保护，逗号是分隔符**；每个 token 还原 `__`→空格后各写一行 `license = <license>`；完全留空 → **不写任何 license 行**。每个 license 一行（.PKGINFO 允许重复键）。

### 4.3 问题 3：是否手工编辑 .PKGINFO / .INSTALL（3214–3249 行）

- 触发条件：**只有 `-Q` 跳过**（`if [[ $Quiet != set ]]`，3215 行）。**`-q` 仍会问**——这正是两旗标的核心区别。
- 两个变体：
  - 存在 `.INSTALL`（3216–3231 行）提示原文（带颜色转义，语义文本）：
    `If you want to edit .PKGINFO and .INSTALL files (in this order), press (1) For vi (2) For nano (3) For default editor (4) For a custom editor or any other key to continue: `
    `read -n 1 number`（单键，无默认值；其它任意键=继续）。
    - `1` → `vi .PKGINFO; vi .INSTALL`
    - `2` → `nano .PKGINFO; nano .INSTALL`
    - `3` → `$EDITOR .PKGINFO; $EDITOR .INSTALL`，失败则 `Error: No default editor has been set or no such command`
    - `4` → 追问 `Enter command for running custom editor: `（`read custom_editor`），执行 `$custom_editor .PKGINFO; $custom_editor .INSTALL`，失败则 `Error: No command given or no such command`
    - 其它键 → 仅打印换行。
  - 不存在 `.INSTALL`（3232–3248 行）：同上但只编辑 `.PKGINFO`，文案为 `If you want to edit .PKGINFO file, press (1) For vi ...`。
- 该问题发生在 `.PKGINFO/.INSTALL` 全部生成完之后（3212 行 `rm -rf tempfile*` 之后）、`.MTREE` 打包（3254 行）之前。

### 4.4 问题 4（伪问题）：PKGBUILD 头部 Maintainer/Contributor（3292–3301 行）

- 不提示输入；`-q`/`-Q` 时写空值：
  ```bash
  if [[ $quiet == set  ]] || [[ $Quiet == set ]]; then
      echo "# Maintainer: " >> PKGBUILD
      echo "# Contributor: " >> PKGBUILD
  else
      echo "# Maintainer: $(grep '^packager =' .PKGINFO | gawk '{print $3}')" >> PKGBUILD
      echo "# Contributor: $(grep '^packager =' .PKGINFO | gawk '{print $3}')" >> PKGBUILD
  fi
  ```
  非静默时两行都取 `.PKGINFO` 的 `packager =` 值第 3 字段（即 Packager 名）。

### 4.5 `-q` vs `-Q` 语义总结

| 行为 | `-q` | `-Q` |
|---|---|---|
| Packager 提问 | 跳过，写 `Unknown Packager` | 同左 |
| License 提问 | 跳过，写 `custom` | 同左 |
| 编辑 .PKGINFO/.INSTALL 提问 | **保留**（仍询问） | 跳过 |
| PKGBUILD Maintainer/Contributor | 空值 | 空值 |

---

## 5. PKGBUILD 的 `source`/`sha512sums` 双架构占位逻辑（3390–3412 行）

前置：仅 `-p`/`-P` 时生成 PKGBUILD（3290–3293 行）；判定依据是 `.PKGINFO` 的 `arch =` 行（已经过 i386→i686、amd64→x86_64 映射；pseudo 恒为 x86_64）。校验用的真实校验和始终是**输入 deb 文件本身**：`sha512sum "$package_with_full_path" | gawk '{print $1}'`。

### 5.1 source（3390–3399 行，原文）

```bash
if [[ $pseudo != set ]]; then
	if [[ $(grep -q '^arch = i686$' .PKGINFO; echo $?) == 0 ]] || [[ $(grep -q '^arch = x86_64$' .PKGINFO; echo $?) == 0 ]]; then
		echo "source_i686=(\"PUT_FULL_URL_FOR_DOWNLOADING_i386_DEB_PACKAGE_HERE\")" >> PKGBUILD
		echo "source_x86_64=(\"PUT_FULL_URL_FOR_DOWNLOADING_amd64_DEB_PACKAGE_HERE\")" >> PKGBUILD
	else
		echo "source=(\"PUT_FULL_URL_FOR_DOWNLOADING_DEB_PACKAGE_HERE\")" >> PKGBUILD
	fi
else
	echo "source=(\"PUT_FULL_URL_FOR_DOWNLOADING_i386_DEB_PACKAGE_HERE\")" >> PKGBUILD
fi
```

条件与占位文案：
| 条件 | 输出 |
|---|---|
| 非 pseudo 且 arch ∈ {i686, x86_64} | `source_i686=("PUT_FULL_URL_FOR_DOWNLOADING_i386_DEB_PACKAGE_HERE")` 与 `source_x86_64=("PUT_FULL_URL_FOR_DOWNLOADING_amd64_DEB_PACKAGE_HERE")` |
| 非 pseudo 且其它 arch（armhf/arm64/all） | `source=("PUT_FULL_URL_FOR_DOWNLOADING_DEB_PACKAGE_HERE")` |
| pseudo | `source=("PUT_FULL_URL_FOR_DOWNLOADING_i386_DEB_PACKAGE_HERE")`（单元素，i386 占位） |

### 5.2 sha512sums（3400–3412 行，原文）

```bash
if [[ $pseudo != set ]]; then
	if [[ $(grep -q '^arch = i686$' .PKGINFO; echo $?) == 0 ]]; then
		echo "sha512sums_i686=('$(sha512sum "$package_with_full_path" | gawk '{print $1}')')" >> PKGBUILD
		echo "sha512sums_x86_64=('PUT_SHA512SUM_OF_amd64_DEB_PACKAGE_HERE')" >> PKGBUILD
	elif [[ $(grep -q '^arch = x86_64$' .PKGINFO; echo $?) == 0 ]]; then
		echo "sha512sums_i686=('PUT_SHA512SUM_OF_i386_DEB_PACKAGE_HERE')" >> PKGBUILD
		echo "sha512sums_x86_64=('$(sha512sum "$package_with_full_path" | gawk '{print $1}')')" >> PKGBUILD
	else
		echo "sha512sums=('$(sha512sum "$package_with_full_path" | gawk '{print $1}')')" >> PKGBUILD
	fi
else
	echo "sha512sums=('$(sha512sum "$package_with_full_path" | gawk '{print $1}')')" >> PKGBUILD
fi
```

条件与文案：
| 条件 | 输出 |
|---|---|
| 非 pseudo 且 arch = i686 | `sha512sums_i686=('<输入 deb 的真实 sha512>')` + `sha512sums_x86_64=('PUT_SHA512SUM_OF_amd64_DEB_PACKAGE_HERE')` |
| 非 pseudo 且 arch = x86_64 | `sha512sums_i686=('PUT_SHA512SUM_OF_i386_DEB_PACKAGE_HERE')` + `sha512sums_x86_64=('<输入 deb 的真实 sha512>')` |
| 非 pseudo 且其它 arch | `sha512sums=('<真实 sha512>')`（单数组） |
| pseudo | `sha512sums=('<真实 sha512>')`（单数组） |

### 5.3 要点与不对称性（翻译成 Rust 时注意）

1. **source 与 sha512 的判定不对称**：source 用"arch 是 i686 **或** x86_64"二选一双占位；sha512 对 i686/x86_64 分别独立分支且**必有一个是真实值**（当前转换的那个 arch 的 deb 校验和是算出来的，另一 arch 是占位符）。
2. 占位符全集（照抄，翻译时作为常量）：
   - `PUT_FULL_URL_FOR_DOWNLOADING_i386_DEB_PACKAGE_HERE`
   - `PUT_FULL_URL_FOR_DOWNLOADING_amd64_DEB_PACKAGE_HERE`
   - `PUT_FULL_URL_FOR_DOWNLOADING_DEB_PACKAGE_HERE`
   - `PUT_SHA512SUM_OF_i386_DEB_PACKAGE_HERE`
   - `PUT_SHA512SUM_OF_amd64_DEB_PACKAGE_HERE`
3. pseudo 的不一致组合：arch 写 `('x86_64')`（3310–3322 行 else 分支，当 pkgname 带 lib32- 前缀时）或 `('i686' 'x86_64')`（无前缀时），但 source 恒为单 i386 占位、sha512sums 恒为单真实值——即 pseudo 的 PKGBUILD 不提供双架构 source 数组。
4. 真实校验和对象是 `package_with_full_path`（186 行 `readlink -f` 后的原始 .deb），不是解包内容。
5. 相关相邻逻辑（便于定位）：`options=('!strip' '!emptydirs')`（3386 行）；`.INSTALL` 存在时写 `install=${pkgname}.install`（3387–3389 行，注意等号后无引号）；PKGBUILD 首行 `# Generated by debtap`（3294 行）；pkgname 行可能追加 `-bin` 后缀（3302–3306 行：pkgname 非 lib32/非 -multilib 且 `usr/bin` 非空时 `pkgname=…-bin`）；pkgver/pkgrel 拆分自 `.PKGINFO` 的 `pkgver = x-rel`（3307–3308 行）。
