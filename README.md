# Sonde

**Sonde** 是 Linux 上的 D-Bus 观察台。用 Rust 和 GPUI 浏览服务、调用方法、读写属性，并实时查看总线消息。

> **为什么叫 Sonde？** *Sonde* 在法语里是「探针」。桌面上看似简单的一次操作，背后可能是多个进程在通过 D-Bus 对话。Sonde 就是观察这些对话的一支探针：让你看见谁在发起调用、谁在回应，以及系统正在广播哪些变化。

[下载与安装](#下载与安装) · [快速上手](#快速上手) · [从源码构建](#从源码构建) · [反馈问题](https://github.com/mhduiy/sonde/issues)

![Sonde 浅色界面：对象路径、方法调用结果表格与实时消息](docs/screenshot.png)

<details>
<summary>深色界面与 JSON 结果</summary>

![Sonde 深色界面：方法参数、JSON 返回值与信号监听](docs/screenshot-dark.png)

</details>

## 下载与安装

从 [GitHub Releases](https://github.com/mhduiy/sonde/releases) 选择与你系统架构匹配的文件。`uname -m` 输出 `x86_64` 选 `amd64`，输出 `aarch64` 选 `arm64`。

如果还没有公开版本，可以在 [Actions](https://github.com/mhduiy/sonde/actions/workflows/build.yml) 最近一次成功构建的 Artifacts 中下载构建产物，或[从源码构建](#从源码构建)。

| 文件 | 适用场景 |
|---|---|
| `sonde_<版本>_<架构>.deb` | Debian 系及其兼容发行版：通过 APT 安装，会注册桌面入口和图标 |
| `sonde_<版本>_linux_<架构>.tar.gz` | 不安装到系统：解压后直接运行 `./sonde` |
| `SHA256SUMS` | 校验下载的安装包或压缩包 |

例如，安装下载到当前目录的 amd64 `.deb`：

```bash
sudo apt install ./sonde_*_amd64.deb
sonde
```

发布包在 Debian 12 上构建。需要 Wayland 或 X11 会话和可用的 Vulkan 驱动；压缩包不捆绑系统库，也不是静态二进制。在 Debian 12 上，压缩包所需的库可以用以下命令安装：

```bash
sudo apt install libfontconfig1 libfreetype6 libvulkan1 libwayland-client0 \
  libwayland-cursor0 libxcb1 libxkbcommon0 libxkbcommon-x11-0
```

解压 `.tar.gz` 后，进入解压出的目录运行 `./sonde`。如果系统缺中文字体，可安装 `fonts-noto-cjk`；如果没有 Vulkan 驱动，使用发行版提供的显卡驱动（Mesa 用户可安装 `mesa-vulkan-drivers`）。

校验单个下载文件：`sha256sum --ignore-missing --check SHA256SUMS`。提示 `OK` 表示本地文件通过校验。

## 快速上手

1. 默认打开会话总线。在左侧过滤并选中 `org.freedesktop.DBus`。
2. 在中间对象树里选 `ListNames`，点击右侧「发送调用」，查看返回的服务名列表。
3. 点击底部「开始监听」，输入 `svc:org.freedesktop.DBus`，再调用一次方法即可看到请求和回复。

### 浏览与操作

- 服务列表显示运行状态，后台刷新不抢滚动位置；选中未运行、支持按需激活的服务后，可在对象树面板点击「启动服务」。
- 对象树按路径展示接口、方法、信号和属性。权限徽标 `ro`、`rw`、`wo` 分别表示只读、读写、只写。
- 方法按 D-Bus 签名生成参数表单。属性可读取、轮询或写入；可读属性写入成功后会尝试回读确认。
- 右键方法、信号或属性可复制对应的 `busctl` 命令；属性命令遵循其读写权限。
- 返回值支持原始值、JSON、表格或图片预览，具体标签页取决于返回数据。点击「放大」可在大窗口中查看。

### 消息监听与过滤

用空格组合过滤条件，所有条件必须同时匹配；不带字段名时匹配消息摘要和元数据。例如 `svc:org.deepin.dde.Appearance1 type:signal prop:Opacity`。

| 字段 | 含义 |
|---|---|
| `type` | `method_call`、`method_return`、`signal` 或 `error` |
| `iface` / `member` / `path` / `sig` | 接口、成员、对象路径、签名 |
| `sender` / `dest` / `svc` | 发送方、接收方、发送或接收服务 |
| `prop` | 在消息摘要中匹配属性名 |

点击消息可查看完整解码；点击发送方或接收方可跳到对应服务。系统总线若拒绝 `BecomeMonitor`，Sonde 会降级为只监听广播信号。对象树只显示服务公开的内省数据。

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

Debian 包使用 `debian/control` 声明构建依赖。打包会下载并校验固定版本的 Rust 到 `debian/rust-toolchain/`，不使用或升级系统 Rust，也不需要 `-d`。pbuilder 构建阶段需要允许联网（`USENETWORK=yes`），并能访问 `static.rust-lang.org` 和 Cargo 依赖源。

```bash
dpkg-buildpackage -b -us -uc  # 产物 sonde_<版本>_<架构>.deb 在仓库上一级目录
```

安装包包含 `/usr/bin/sonde`、桌面入口、hicolor 图标与 manpage。

## 命令行

| 参数 | 说明 |
|---|---|
| `--bus session\|system` | 要监听的总线（默认 session） |
| `--service <dest>` | 启动时自动打开的服务 |
| `--dark` / `--light` | 指定主题（默认跟随系统） |
| `--filter <query>` | 启动时设置过滤条件并开始监听 |

自检 / 截图（`--screenshot` 可无显示渲染）：

| 参数 | 说明 |
|---|---|
| `--demo` | 监听 + 打开服务 + 选个方法真跑一次，一条命令走完三条链路 |
| `--demo-method <name>` / `--demo-seed <value>` | 自检时优先选中的方法、给第一个字符串参数填的值 |
| `--force-tab image\|table\|json\|text` / `--expand-json` | 强制输出页签 / JSON 默认展开 |
| `--size <WxH>` / `--screenshot <path>` / `--screenshot-delay <ms>` | 窗口尺寸 / 渲染一帧存 PNG 后退出 / 截图前等待 |
| `--dump-tree` | 打印对象树的行（id/kind/name/depth）后退出 |

### 无界面调用

```bash
# 查询会话总线上当前运行的服务，无需打开 GUI
sonde --call org.freedesktop.DBus.ListNames \
  --call-dest org.freedesktop.DBus --call-path /org/freedesktop/DBus
```

输出为 JSON。`--call-args` 接受 JSON 数组，并支持传入带 `kind` 的类型节点来构造 `a{sv}`、`v` 等复杂参数。完整参数见 `sonde --help`。

## GitHub 构建与发布

- 向 `master` 提交或发起 PR 后，[Actions](https://github.com/mhduiy/sonde/actions/workflows/build.yml) 在 Debian 12 环境中分别构建并测试 `amd64`、`arm64`；每个构建的 Artifacts 都提供 `.deb` 和 `.tar.gz`。
- 发布时同步更新 `Cargo.toml`、`Cargo.lock`、`debian/changelog` 和 `debian/sonde.1` 的应用版本，再给对应提交打 `v<版本>` 标签并推到远端。标签必须与包版本一致，两个架构构建都成功后才会发布四个文件和 `SHA256SUMS`。普通分支推送和 PR 不会发布。

## 许可证

Sonde 使用 [GPL-3.0-or-later](LICENSE)；版权信息见 [debian/copyright](debian/copyright)。
