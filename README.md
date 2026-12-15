# clash-verge-cli

Linux 终端下的 [mihomo](https://github.com/MetaCubeX/mihomo) 管理界面。后端逻辑复用自
[Clash Verge Rev](https://github.com/clash-verge-rev/clash-verge-rev)，界面用
[ratatui](https://ratatui.rs) 重写，不依赖 Tauri、WebView 或任何 Web 技术。界面语言为中文。

## 功能

| 页面 | 内容 |
| --- | --- |
| 首页 | 当前订阅和流量、当前节点、代理模式、网站测试、流量统计、IP 信息、Clash 信息、系统信息 |
| 代理 | 代理组和节点、选择节点、延迟测试、排序、过滤、代理集合更新 |
| 订阅 | 导入链接或本机 YAML 文件、切换、更新、删除、按间隔自动更新，以及操作菜单：分享二维码、编辑信息、编辑文件、编辑规则、编辑节点、编辑代理组、扩展覆写配置、扩展脚本、打开文件、更新（代理）。另有全局扩展覆写配置和全局扩展脚本 |
| 连接 | 实时连接列表和速度、详情、关闭单个或全部、排序、过滤 |
| 规则 | 规则列表、过滤、规则集合更新 |
| 日志 | 内核实时日志、等级、暂停、清除、过滤 |
| 设置 | Clash 设置、内核管理、查看当前配置、升级程序，见下文 |

设置页包含：

- Clash 设置：局域网连接、DNS 覆写和 DNS 设置、IPv6、统一延迟、日志等级、端口设置、外部控制、流量隧道管理。
- Clash 内核：在正式版和预览版之间切换、重启、升级、停止和启动、更新 GeoData。
- Verge 高级设置：当前配置，即内核正在使用的完整配置，只读；以及升级程序。

首次启动时如果还没有内核，程序会询问是否从 GitHub（MetaCubeX/mihomo）下载。也可以先运行 `clash-verge-cli init` 把配置、内核和 GeoData 准备好，见“安装和初始化”。

暂未实现：系统代理、TUN 模式（固定关闭）、服务模式、首页的“网络设置”卡片、备份。

## 安装和初始化

从 [Releases](https://github.com/H2CO3Bearcard/clash-verge-tui/releases) 安装预编译的二进制，支持 x86_64 和 aarch64 的 Linux（glibc 2.35 及以上）：

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/H2CO3Bearcard/clash-verge-tui/releases/latest/download/clash-verge-cli-installer.sh | sh
```

安装脚本把 `clash-verge-cli` 放进 `~/.local/bin`。也可以在发布页手动下载对应架构的 `.tar.xz` 包解压。

然后初始化：

```sh
clash-verge-cli init           # 写出默认配置，下载内核和 GeoData，然后退出
clash-verge-cli init --force   # 内核和 GeoData 已经存在时也重新下载
clash-verge-cli                # 启动界面
```

`init` 做三件事，每一步都可以重复运行：

- 建好数据目录，为缺失的配置文件写入默认内容。已有的配置文件不会被改动。
- 下载当前选用的内核（默认是 Mihomo 正式版）到数据目录的 `bin/`。已经安装时跳过。
- 下载 `geoip.metadb` 和 `GeoSite.dat` 到数据目录。已经存在时跳过。内核启动后看到它们就不会再自己下载。

内核和 GeoData 都从 GitHub 下载。`init` 遵循代理环境变量：

```sh
https_proxy=http://127.0.0.1:7890 clash-verge-cli init
```

- 按 `https_proxy`、`all_proxy`、`http_proxy` 的顺序取第一个设置了的（大写的写法也认），支持 `http://`、`socks5://` 和带用户名密码的地址。
- 设置了代理就只经它下载，代理不可用时报错退出，不会绕过代理直连。没有设置就直连。
- 有一项下载失败时退出码为 1。重新运行会跳过已完成的部分。

界面在运行时 `init` 会直接退出，这时配置已经建好，内核可以在设置页安装或升级。内核在后台运行时 `init --force` 只替换内核文件，不重启内核。

## 升级程序

程序内置 [axoupdater](https://crates.io/crates/axoupdater) 库，不需要额外的更新器可执行文件，发行包里仍然只有 `clash-verge-cli` 一个程序。

```sh
clash-verge-cli upgrade --check   # 只检查有没有新版本
clash-verge-cli upgrade           # 检查并升级当前程序
```

设置页的入口在“Verge 高级设置 → 升级程序”，操作与 `upgrade` 相同，检查结果和升级结果会显示在状态栏。

- 升级会下载新版本的安装脚本，由它校验并替换当前程序。当前进程继续运行旧版本，重新启动 `clash-verge-cli` 后生效；后台运行的内核不受影响。
- 安装脚本安装的版本通过 `~/.config/clash-verge-cli/clash-verge-cli-receipt.json` 里记录的目录定位当前程序；设置了 `XDG_CONFIG_HOME` 时凭据在 `$XDG_CONFIG_HOME/clash-verge-cli/`。手动解压的版本按可执行文件所在目录升级，第一次升级会写出同样的安装凭据。当前程序所在目录需要可写。
- 当前程序不在凭据记录的安装目录里时会拒绝升级，避免把另一处安装覆盖掉。这时重新运行安装脚本安装一份即可。
- `upgrade` 遵循 `https_proxy`、`all_proxy`、`http_proxy` 环境变量（大写写法也认），下载安装脚本和安装脚本下载发行包都经代理；没有设置就直连。设置了代理但代理不可用时直接报错，不会绕过代理直连。
- GitHub 的未认证 API 对每个出口 IP 限制每小时 60 次，经共享代理时可能返回 403。可以设置 `GH_TOKEN` 或 `GITHUB_TOKEN`（优先用 `GH_TOKEN`，只需要能读取公开仓库发布的只读令牌）提高限额；也可以换代理节点、在能直连时去掉代理环境变量重试，或等待额度重置。

## 订阅文件的编辑

订阅菜单（`m`）和全局扩展菜单（`o`）里的编辑项都用外部编辑器打开。编辑器按 `$VISUAL`、`$EDITOR`、
`sensible-editor`、`editor`、`vim`、`vi`、`nano` 的顺序查找。

- 编辑的是 `edit/` 目录里的工作副本。保存并退出编辑器后先校验，通过了才写入订阅目录。
- 文件影响当前订阅时内核立即重新加载配置。没通过校验时文件保持原样，可以选择带着改过的内容回到编辑器。
- 规则、节点、代理组在 Clash Verge Rev 里是可视化编辑器，这里直接编辑同一份 YAML，
  格式是 `prepend`、`append`、`delete` 三个列表。
- “打开文件”在只读弹窗里显示订阅文件的内容和路径，不会启动别的程序。
- “更新”不走代理。“更新（代理）”在设置了 `https_proxy` 等环境变量时用它，否则经内核的代理端口下载。
- 二维码的内容是订阅链接加上 `name` 参数，与 Clash Verge Rev 相同，可以用手机上的客户端扫码导入。

扩展的执行顺序：订阅原文 → 应用设置 → 全局扩展覆写配置 → 全局扩展脚本 → 订阅的扩展覆写配置 → 订阅的扩展脚本 → 应用设置回写。

## 局域网连接

代理端口始终在 `127.0.0.1` 上监听。开启局域网连接是在这之外增加监听地址，本机上的程序一直可以用 `127.0.0.1` 连接代理。

设置页的“局域网连接”打开一个表单：

| 表单项 | 保存位置 | 说明 |
| --- | --- | --- |
| 允许局域网连接 | `config.yaml` 的 `allow-lan` | 关闭时代理端口只在 `127.0.0.1` 上监听 |
| 监听地址 | `verge.yaml` 的 `lan_bind_addresses` | 全部地址，或勾选若干个网卡地址，可以多选 |
| 允许的来源 IP 段 | `config.yaml` 的 `lan-allowed-ips` | 留空表示不限制 |
| 禁止的来源 IP 段 | `config.yaml` 的 `lan-disallowed-ips` | 优先于允许的来源 |
| 用户名、密码 | `config.yaml` 的 `authentication` | HTTP 和 SOCKS5 代理共用，明文保存 |
| 本机免验证 | `config.yaml` 的 `skip-auth-prefixes` | 从 `127.0.0.1` 连接时不需要用户名和密码 |

保存后立即生效，不需要重启内核。

监听地址的两种选法：

- **全部地址**：在本机所有地址上监听，包括以后新增的网卡。运行时配置里是 `allow-lan: true` 加 `bind-address: "*"`。
- **指定地址**：只在 `127.0.0.1` 和勾选的地址上监听。mihomo 的 `bind-address` 只能填一个地址，填了就不再监听 `127.0.0.1`，
  所以这里不用它。运行时配置里 `allow-lan` 是 `false`，内核的默认监听留在 `127.0.0.1`，
  每个勾选的地址另有一组名称以 `clash-verge-cli-lan-` 开头的 `listeners` 入站，端口与“端口设置”里已启用的端口相同。
  订阅自己的 `listeners` 原样保留。

需要注意：

- 来源限制和代理验证对所有监听地址都生效。限制来源时 `127.0.0.0/8` 和 `::1` 会自动加入允许的来源，
  否则程序自己的请求（订阅经代理更新、网站测试、IP 查询）也会被拒绝。
- 关闭“本机免验证”后，程序自己的请求会带上配置的用户名和密码。
- 勾选的地址后来从本机消失时（网卡拔掉、地址变了），内核在这个地址上监听不了，其他地址不受影响。
  保存时会提示哪些地址没有监听上；这个地址在表单里标为“不在本机”，可以取消勾选。
- 指定地址时“当前配置”里的 `allow-lan` 是 `false`，这是有意的，见上面的说明。
- 来源限制和代理验证的配置项，以及 `bind-address`，不属于应用接管的字段。订阅的扩展覆写配置或扩展脚本如果写了它们，
  以扩展的结果为准，设置页显示的仍是保存的值。实际生效的值可以在“当前配置”里看到。
- 旧版本把单个监听地址写在 `bind-address` 里。升级后它被当作“指定地址”里勾选的一项，`127.0.0.1` 同时恢复监听。

## 单实例和后台更新订阅

同一个数据目录只能运行一个 clash-verge-cli。第二个实例会报错退出。要同时运行多个，用 `CLASH_VERGE_CLI_HOME` 指定不同的数据目录。

订阅的自动更新由界面进程里的定时任务完成，界面退出后就停了，内核继续使用最后一份配置。
要在界面没开的时候也更新订阅，用 `update` 子命令配合定时器：

```sh
clash-verge-cli update         # 更新已到更新时间的远程订阅，然后退出
clash-verge-cli update --all   # 更新全部远程订阅，然后退出
```

内核在运行时，当前订阅更新后立即应用。内核没有运行时只保存到磁盘。界面在运行时这个命令什么都不做，直接成功退出。
有订阅更新失败时退出码为 1。

systemd 用户定时器的例子，每 15 分钟检查一次：

```ini
# ~/.config/systemd/user/clash-verge-cli-update.service
[Unit]
Description=Update clash-verge-cli subscriptions

[Service]
Type=oneshot
ExecStart=%h/.local/bin/clash-verge-cli update
```

```ini
# ~/.config/systemd/user/clash-verge-cli-update.timer
[Unit]
Description=Update clash-verge-cli subscriptions periodically

[Timer]
OnBootSec=2min
OnUnitActiveSec=15min

[Install]
WantedBy=timers.target
```

```sh
systemctl --user daemon-reload
systemctl --user enable --now clash-verge-cli-update.timer
loginctl enable-linger "$USER"   # 可选：没有登录会话时也运行
```

`ExecStart` 里的路径换成二进制实际所在的位置。用了别的数据目录时在 `[Service]` 里加一行
`Environment=CLASH_VERGE_CLI_HOME=/路径`。用 cron 的话：`*/15 * * * * /路径/clash-verge-cli update`。

## 构建和运行

从源码构建。只支持 Linux。需要 Rust 1.100.1（`rust-toolchain.toml` 会自动选用）。

```sh
cargo build --release
./target/release/clash-verge-cli init
./target/release/clash-verge-cli
```

内核下载支持 x86_64、x86、aarch64、arm、riscv64、loongarch64。

## 按键

每个页面可用的按键显示在屏幕最下面一行，按 `?` 可以看当前页面的完整按键表。

通用：

| 按键 | 作用 |
| --- | --- |
| `1`–`7`、`Tab`、`Shift+Tab` | 切换页面 |
| `↑` `↓`、`j` `k` | 移动光标 |
| `PgUp` `PgDn`、`g` `G` | 翻页、到开头、到末尾 |
| `←` `→`、`h` `l` | 在左右两栏之间切换 |
| `/` | 过滤，`Enter` 确认，`Esc` 清除 |
| `n` | 通知记录 |
| `?` | 帮助 |
| `q`、`Ctrl+C` | 退出 |

各页面：

| 页面 | 按键 |
| --- | --- |
| 首页 | `m` 模式，`Enter` 选节点，`p` 代理组，`d` 测延迟，`t` 网站测试，`i` 刷新 IP，`u` 更新订阅 |
| 代理 | `Enter` 选择（自动选择类的组再按一次取消固定），`d` 测延迟，`s` 排序，`m` 模式，`v` 代理集合 |
| 订阅 | `i` 导入，`Enter` 使用，`m` 操作菜单，`o` 全局扩展，`u` 更新，`U` 更新全部，`e` 编辑信息，`x` 删除，`r` 重新激活 |
| 连接 | `Enter` 详情，`x` 关闭连接，`X` 关闭全部，`s` 排序 |
| 规则 | `r` 刷新，`v` 规则集合 |
| 日志 | `l` 等级，`p` 暂停，`c` 清除，`Enter` 全文，`G` 回到最新 |
| 设置 | `Enter` 修改或执行，`Space` 切换开关 |

代理集合和规则集合里，`u` 更新选中的一个，`U` 更新全部。
表单里用 `↑` `↓` 或 `Tab` 切换字段，`Space` 或 `←` `→` 切换开关和选项，`Enter` 保存，`Esc` 取消。

## 内核的运行方式

内核作为独立进程启动，通过数据目录里的 Unix 套接字控制。退出时可以选择：

- 让内核继续在后台运行。下次启动 clash-verge-cli 会自动接管它。
- 同时停止内核。

收到 `SIGTERM` 或 `SIGHUP`（例如关掉终端窗口）时程序直接退出，内核保持运行。

## 数据目录

默认在 `~/.local/share/clash-verge-cli`：

| 路径 | 内容 |
| --- | --- |
| `bin/verge-mihomo`、`bin/verge-mihomo-alpha` | 正式版和预览版内核 |
| `verge.yaml` | 本程序的设置 |
| `config.yaml` | Clash 基础设置（端口、外部控制等） |
| `dns_config.yaml` | DNS 覆写的内容 |
| `profiles.yaml`、`profiles/` | 订阅列表和订阅文件 |
| `clash-verge.yaml` | 生成给内核的运行时配置 |
| `verge-mihomo.sock` | 内核的控制套接字 |
| `clash-verge-cli.lock` | 单实例锁，内容是持有者的进程号和角色 |
| `edit/` | 编辑订阅文件时的工作副本，编辑结束后删除 |
| `geoip.metadb`、`GeoSite.dat` | GeoData，由 `init` 下载，或由内核在用到时下载 |
| `logs/latest.log`、`logs/core.log` | 程序日志和内核输出 |

订阅链接通常带有令牌。界面和日志里会遮掩它，但 `profiles.yaml` 里保存的是完整链接，请不要公开这个文件。

## 环境变量

| 变量 | 作用 |
| --- | --- |
| `CLASH_VERGE_CLI_HOME` | 改用另一个数据目录 |
| `CLASH_VERGE_CLI_LOG` | 程序日志等级：`error`、`warn`、`info`（默认）、`debug`、`trace` |
| `VISUAL`、`EDITOR` | 编辑订阅文件时使用的编辑器，可以带参数 |
| `https_proxy`、`all_proxy`、`http_proxy` | `init` 下载内核和 GeoData 时使用的代理；“更新（代理）”和订阅更新失败后的重试也用它 |

## 开发

本项目只面向 Linux。在 macOS 上可以用 [OrbStack](https://orbstack.dev) 的虚拟机构建和测试：

```sh
orb create ubuntu mihomo-tui-test          # 只需一次，并在虚拟机里装好 rustup
scripts/vm.sh cargo test --workspace       # 同步源码到虚拟机并执行命令
scripts/vm.sh cargo clippy --all-targets
```

`MIHOMO_TUI_VM` 可以指定别的虚拟机名字。

代码结构：

| 路径 | 来源 |
| --- | --- |
| `crates/clash-verge-*` | 取自 Clash Verge Rev 的 `crates/`，其中 6 个原样使用，`logging`、`profile`、`proxy-view` 去掉了 Tauri 和桌面端相关的部分 |
| `crates/mihomo-api` | 移植自 tauri-plugin-mihomo，去掉了 Tauri 插件外壳和 TypeScript 绑定 |
| `src/config`、`src/core`、`src/enhance`、`src/feat`、`src/utils` | 移植自 Clash Verge Rev 的 `src-tauri/src`，去掉了系统代理、托盘、服务模式、窗口等桌面端部分 |
| `src/tui` | 新写的终端界面 |

各层的职责、配置更新和内核管理的流程、界面的事件循环见[架构说明](docs/ARCHITECTURE.md)。

### 发布

发布由 [cargo-dist](https://github.com/axodotdev/cargo-dist) 0.34.0 完成，配置在 `dist-workspace.toml`，
工作流 `.github/workflows/release.yml` 由它生成，不要手改。发一个新版本：

```sh
# 先把 Cargo.toml 里的 version 改成新版本号并提交
git tag v0.1.0
git push origin main v0.1.0
```

推送版本号形式的标签后，工作流在 GitHub 的 x86_64 和 aarch64 Linux runner 上各构建一份，
连同安装脚本、校验和、源码包一起发到 GitHub Release。标签里的版本号要与 `Cargo.toml` 的 `version` 一致。
对 Pull Request 只运行 `dist plan` 检查配置，不构建。

改了 `dist-workspace.toml` 之后要重新生成工作流：`dist generate`。

## 致谢

- [Clash Verge Rev](https://github.com/clash-verge-rev/clash-verge-rev)：配置管理、订阅、内核管理等核心逻辑，以及界面的中文文案。
- [tauri-plugin-mihomo](https://github.com/clash-verge-rev/tauri-plugin-mihomo)：mihomo 控制接口的客户端。
- [tristr](https://github.com/Tunglies/tristr)：字符串类型。
- [mihomo](https://github.com/MetaCubeX/mihomo)、[ratatui](https://github.com/ratatui/ratatui)、[crossterm](https://github.com/crossterm-rs/crossterm)。

## 许可证

[GPL-3.0](LICENSE)，与 Clash Verge Rev 相同。
