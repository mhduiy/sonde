# Sonde

Linux 上的 D-Bus 调试工作台。通过 SSH 调试远端总线，或在本机浏览服务、构造调用参数、读写属性和监听消息。

> **Sonde** 在法语里是「探针」：从一次桌面操作，追到背后的 D-Bus 调用、回复与信号。

[下载与安装](#下载与安装) · [为什么用 Sonde](#为什么用-sonde) · [快速上手](#快速上手) · [远程调试](#远程调试) · [从源码构建](#从源码构建) · [反馈问题](https://github.com/mhduiy/sonde/issues)

![Sonde 浅色界面：对象路径、方法调用结果表格与实时消息](docs/screenshot.png)

<details>
<summary>深色界面与 JSON 结果</summary>

![Sonde 深色界面：方法参数、JSON 返回值与信号监听](docs/screenshot-dark.png)

</details>

## 为什么用 Sonde

| 调试场景 | 常用工具 | Sonde 的做法 |
|---|---|---|
| 调试另一台机器的桌面服务 | SSH 登录后用终端命令查看，或在远端打开图形工具 | 复用 SSH 配置，在本地界面浏览、调用和监听远端 D-Bus；远端已有 SSH 和桥接工具即可，不必安装 Sonde 或部署常驻代理 |
| 找到接口，验证属性 | 用 [D-Feet](https://gitlab.gnome.org/Archive/d-feet) 或 [D-Spy](https://apps.gnome.org/Dspy/) 浏览接口；用 `busctl` 读写 | 标出 `ro` / `rw` / `wo`，按签名填写新值；写入后尝试回读可读属性，也支持定时读取 |
| 构造复杂的调用参数 | 在 `busctl` 中手写签名、容器长度和参数 | 按 D-Bus 签名生成表单，逐项填数组、字典、结构体和变体；右键可将表单值拼成可复用的 `busctl` 命令 |
| 追踪一次桌面操作 | 用 `dbus-monitor` 看消息流 | 在同一窗口查看调用、回复、错误和信号；可暂停、按服务或成员筛选，并从消息跳回对应服务 |
| 把调试结果交给别人复现 | 手动记录目标总线和参数 | 右键复制属性读写、方法调用或信号监听命令；远程命令自动带上 SSH 目标和总线地址 |
| 查看复杂返回值 | 在终端查看文本输出 | 按数据类型查看和复制表格、JSON 或原始值；本机图片路径可直接预览 |

界面用 Rust / GPUI，D-Bus 层用 `zbus` / `zvariant`，不依赖 Qt 或 GTK。同一个 `sonde` 程序也支持无界面调用和内省。

## 下载与安装

从 [GitHub Releases](https://github.com/mhduiy/sonde/releases) 选择与你系统架构匹配的文件。`uname -m` 输出 `x86_64` 选 `amd64`，输出 `aarch64` 选 `arm64`。

| 文件 | 适用场景 |
|---|---|
| `sonde_<版本>_<架构>.deb` | Debian 系及其兼容发行版：通过 APT 安装，会注册桌面入口和图标 |
| `sonde-<版本>-<包修订>-x86_64.pkg.tar.zst` | Arch Linux x86_64：用 `sudo pacman -U ./sonde-*.pkg.tar.zst` 安装 |
| `sonde_<版本>_linux_<架构>.tar.gz` | 解压后直接运行 `./sonde`，或用 `sudo ./install.sh` 安装桌面入口和图标 |
| `SHA256SUMS` | 校验下载的安装包或压缩包 |

安装示例（amd64）：

```bash
sudo apt install ./sonde_*_amd64.deb
sonde
```

`.deb` 和 `.tar.gz` 基于 Debian 12。图形界面需要 Wayland 或 X11 和可用的 Vulkan 驱动。压缩包仍需系统库，在 Debian 12 上可用以下命令安装：

```bash
sudo apt install libfontconfig1 libfreetype6 libvulkan1 libwayland-client0 \
  libwayland-cursor0 libxcb1 libxkbcommon0 libxkbcommon-x11-0
```

解压后进入目录。直接运行 `./sonde` 不安装任何文件；`sudo ./install.sh` 安装到 `/usr/local`，不替换系统软件包。压缩包不注册 Polkit 策略；需要本机管理员授权时请安装发行版原生包和 `pkexec`。缺少中文字体时可安装 `fonts-noto-cjk`，Mesa 用户可用 `mesa-vulkan-drivers` 提供 Vulkan 驱动。

将 `SHA256SUMS` 放在下载文件旁，运行 `sha256sum --ignore-missing --check SHA256SUMS` 校验。

## 快速上手

1. 默认打开会话总线。在左侧过滤并选中 `org.freedesktop.DBus`。
2. 在中间对象树里选 `ListNames`，点击右侧「发送调用」，查看返回的服务名列表。
3. 点击底部「开始监听」，输入 `svc:org.freedesktop.DBus`，再调用一次方法即可看到请求和回复。

选中未运行且支持按需激活的服务后，可在对象树面板点击「启动服务」。

### 构造参数和复现调用

选中方法后，按右侧表单填写参数；数组和字典可逐项增删，结构体可逐字段填写，变体先设置内部类型。例如，构造 `a{sv}` 时，可新增键 `Enabled`，把对应变体的内部类型设为 `b`，再填写 `true`。右键选择「复制 busctl 调用命令」可把当前表单值拼成命令，由 Sonde 处理容器长度和 Shell 引号。

### 远程调试

点击标题栏「远程连接」，选择 SSH 别名或填入主机、用户名和端口。用户名和端口留空时沿用 OpenSSH 配置，支持密钥、ssh-agent 和跳板机。勾选「在系统钥匙串中记住密码」可免输密码重连，也可随时忘记凭据；钥匙串不可用时不会退回明文存储。

本机需安装 OpenSSH 客户端；远端需已有 SSH 服务和 `systemd-stdio-bridge`，不必开放 D-Bus 网络端口。连接后可浏览、调用和监听远端总线，并查看权限允许读取的进程信息。会话总线默认使用 SSH 登录用户的 UID，也可手动指定。远端总线权限不变，SSH 不传递 D-Bus 文件描述符。点击「断开」返回本地总线。

### 消息监听与过滤

过滤条件用空格分隔且必须同时匹配，例如 `svc:org.deepin.dde.Appearance1 type:signal prop:Opacity`。未指定字段时搜索消息摘要与元数据。

| 字段 | 含义 |
|---|---|
| `type` | `method_call`、`method_return`、`signal` 或 `error` |
| `iface` / `member` / `path` / `sig` | 接口、成员、对象路径、签名 |
| `sender` / `dest` / `svc` | 发送方、接收方、发送或接收服务 |
| `prop` | 在消息摘要中匹配属性名 |

若总线拒绝 `BecomeMonitor`，Sonde 会尝试降级为仅监听广播信号，此时看不到方法调用和回复。对象树只展示服务公开的内省数据。

## 从源码构建

需要 Rust / Cargo 1.100 或更高版本、C/C++ 编译工具和 `pkg-config`。在 Debian 系发行版上安装原生开发依赖：

```bash
sudo apt install build-essential pkg-config libfontconfig-dev libxcb1-dev \
  libxkbcommon-dev libxkbcommon-x11-dev
```

```bash
./build.sh          # 使用根目录 Cargo.lock 构建原生程序
./build/sonde
```

运行测试：`cargo test --locked`。

### Debian 打包

先按 `debian/control` 安装构建依赖。打包会自动下载、校验固定的 Rust 工具链。pbuilder 需允许构建阶段联网（`USENETWORK=yes`），并能访问 `static.rust-lang.org` 和 Cargo 依赖源。

```bash
dpkg-buildpackage -b -us -uc  # 产物 sonde_<版本>_<架构>.deb 在仓库上一级目录
```

### Arch Linux 打包

在 Arch Linux x86_64 上，从当前源码检出构建：

```bash
sudo pacman -S --needed base-devel
cd packaging/arch
makepkg -si
```

## 命令行

| 参数 | 说明 |
|---|---|
| `--bus session\|system` | 要监听的总线（默认 session） |
| `--service <dest>` | 启动时自动打开的服务 |
| `--dark` / `--light` | 指定主题（默认跟随系统） |
| `--filter <query>` | 启动时设置过滤条件并开始监听 |

`sonde --dump-tree` 可无界面查看对象树。截图、自检和其他选项见 `sonde --help`。

### 无界面调用

```bash
# 查询会话总线上当前运行的服务，无需打开 GUI
sonde --call org.freedesktop.DBus.ListNames \
  --call-dest org.freedesktop.DBus --call-path /org/freedesktop/DBus
```

调用结果为 JSON。`--call-args` 接受 JSON 数组，也可传入带 `kind` 的类型节点构造 `a{sv}`、`v` 等复杂参数。

## GitHub 构建与发布

- 向 `master` 提交或发起 PR 后，[Actions](https://github.com/mhduiy/sonde/actions/workflows/build.yml) 构建 Debian 12 的 `amd64`、`arm64` 包及压缩包，以及 Arch Linux 的 `x86_64` 原生包。产物可在对应构建的 Artifacts 下载。
- 发布时同步更新 `Cargo.toml`、`Cargo.lock`、`debian/changelog` 和 `debian/sonde.1` 的应用版本，再给对应提交打 `v<版本>` 标签并推到远端。所有构建通过后，工作流发布两份 `.deb`、两份 `.tar.gz`、一份 Arch 原生包和 `SHA256SUMS`。普通分支推送和 PR 不会发布。

## 许可证

Sonde 使用 [GPL-3.0-or-later](LICENSE)；版权信息见 [debian/copyright](debian/copyright)。
