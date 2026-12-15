# clash-verge-cli 架构说明

本文说明 clash-verge-cli 的代码怎样组织、各部分怎样协作，以及这样设计的原因。读者是要修改或扩展这个项目的开发者。使用方法见 [README](../README.md)。

文中的函数名、常量和路径都对应当前源码。行数是写作时的统计，只用来说明各部分的相对大小。

## 1. 概览

clash-verge-cli 是 Linux 终端下的 mihomo 管理界面。它把 [Clash Verge Rev](https://github.com/clash-verge-rev/clash-verge-rev)（下文称“上游”）的后端逻辑移植过来，去掉 Tauri、WebView 和所有桌面端功能，再用 ratatui 写了一套新的界面。

| 项目 | 内容 |
| --- | --- |
| 产物 | 单个可执行文件 `clash-verge-cli` |
| 语言 | Rust，edition 2024，工具链 1.100.1 |
| 异步运行时 | tokio 多线程运行时 |
| 界面库 | ratatui 0.30.2，crossterm 0.29.0（`event-stream` 特性），unicode-width，qrcode 0.15.0（只用点阵，不带图片输出） |
| 程序升级 | axoupdater 0.10.3（作为库链接进主程序，不附带单独的更新器可执行文件） |
| 目标平台 | 只有 Linux |
| 许可证 | GPL-3.0-only，与上游相同 |
| 上游版本 | Clash Verge Rev 2.6.0，tauri-plugin-mihomo 0.7.1 |

代码量约 2.9 万行：

| 路径 | 行数 | 说明 |
| --- | --- | --- |
| `crates/` | 8,451 | 复用的库，共 10 个 crate |
| `src/config` | 3,601 | 配置状态 |
| `src/core` | 1,754 | 内核控制 |
| `src/enhance` | 330 | 运行时配置的生成入口 |
| `src/feat` | 3,159 | 界面和命令行调用的用例 |
| `src/utils`、`src/process`、`src/constants.rs` | 约 1,600 | 基础设施 |
| `src/main.rs`、`src/cli.rs` | 512 | 命令行入口、单实例锁、`init`、`update` 和 `upgrade` 子命令 |
| `src/tui` | 9,323 | 终端界面 |

## 2. 进程模型

clash-verge-cli 运行时有两个进程：界面进程和 mihomo 内核进程。内核由界面进程启动，但运行在自己的会话里，界面进程退出后它可以继续运行。

```mermaid
flowchart LR
    subgraph TUI["clash-verge-cli 进程"]
        UI["终端界面 src/tui"]
        BE["后端 src/feat、src/core、src/config"]
        UI --> BE
    end
    subgraph CORE["mihomo 内核进程（独立会话）"]
        API["控制接口"]
    end
    BE -- "HTTP 和 WebSocket，经 verge-mihomo.sock" --> API
    BE -- "启动、SIGTERM、SIGKILL" --> CORE
    BE -- "读写" --> FILES[("数据目录：配置、订阅、日志")]
    CORE -- "读取 clash-verge.yaml，输出写入 logs/core.log" --> FILES
    BE -- "内核 -t 校验候选配置" --> CHECK["一次性的内核子进程"]
```

两个进程之间只有三种联系：

- **控制套接字**。界面进程通过数据目录里的 Unix 套接字 `verge-mihomo.sock` 调用内核的控制接口。查询和修改走 HTTP，流量、内存、连接、日志四路实时数据走 WebSocket。
- **文件**。界面进程生成 `clash-verge.yaml`，内核读取它。内核的标准输出和标准错误写进 `logs/core.log`。
- **信号**。停止内核时界面进程发 `SIGTERM`，5 秒后内核还没退出就发 `SIGKILL`。

校验配置时，界面进程会另外运行一次 `内核 -t`。这个子进程只检查配置文件，检查完就退出，与正在运行的内核无关。

另外还有几个短暂存在或独立运行的入口：

- **外部编辑器**。编辑订阅文件时界面进程把终端让给编辑器，等它退出后恢复界面，见第 9.12 节。
- **`clash-verge-cli update`**。同一个可执行文件的子命令，不进界面，更新订阅后退出，见第 8.8 节。它和界面进程靠数据目录里的锁文件互斥，见第 5.3 节。
- **`clash-verge-cli init`**。写出默认配置，下载内核和 GeoData 后退出，见第 8.9 节。同样受锁文件约束。
- **`clash-verge-cli upgrade`**。同一个可执行文件的子命令，升级程序自身后退出，升级时由 axoupdater 运行下载的安装脚本，见第 8.10 节。

## 3. 分层

代码分成六层，调用方向大体是自上而下。

```text
┌─────────────────────────────────────────────────────────────┐
│ src/tui      终端界面：事件循环、页面、弹窗、实时数据流       │
├─────────────────────────────────────────────────────────────┤
│ src/feat     用例：改设置、订阅、程序升级、内核升级、定时更新 │
├─────────────────────────────────────────────────────────────┤
│ src/core     内核控制：生命周期、配置更新管线、校验、通知     │
├─────────────────────────────────────────────────────────────┤
│ src/config   配置状态：四份配置的草稿、订阅索引、DNS 覆写     │
│ src/enhance  把订阅和设置合成运行时配置                       │
├─────────────────────────────────────────────────────────────┤
│ src/utils、src/process、src/constants.rs   基础设施           │
├─────────────────────────────────────────────────────────────┤
│ crates/      复用的库：配置渲染、Draft、订阅、内核 API 客户端 │
└─────────────────────────────────────────────────────────────┘
```

这张图有三点需要补充：

- `src/feat`、`src/core`、`src/config`、`src/enhance` 都不引用 `src/tui`。后端要通知界面时，把事件发进 `core::notify` 的进程内通道，界面是这个通道唯一的接收方。
- `src/core` 和 `src/config` 互相引用，沿用了上游的结构。`src/core` 读写 `Config` 里的草稿；`src/config` 用 `core::notify` 发通知，用 `Handle::mihomo()` 恢复已选节点，启动时用 `CoreConfigValidator` 校验、用 `CoreManager::use_default_config` 回退到最小配置。
- `src/core`、`src/config` 都不引用 `src/feat`。

界面层接触后端的地方集中在六个文件：`tui/actions.rs` 执行操作，`tui/data.rs` 读取内核数据，`tui/streams.rs` 维护实时数据流，`tui/app.rs` 读取配置快照和内核状态，`tui/forms.rs` 读取 `dns_config.yaml` 来填充 DNS 表单，`tui/external.rs` 用 `feat::profile_file` 读出要编辑的文件。页面代码（`tui/pages/`）不调用后端，只读取界面层准备好的数据。例外有两处，都是不涉及后端状态的纯函数：订阅页用 `feat::timer::next_update_time` 计算下次更新时间，设置页用 `config::lan::LanSettings::read` 把配置快照整理成局域网设置的概要。

`src/cli.rs` 与 `src/tui` 平级，是另一个入口。它直接调用 `feat::subscription`、`feat::app_upgrade` 和 `CoreManager`，不经过界面层。

## 4. 复用的库（`crates/`）

根 `Cargo.toml` 定义了一个 workspace，成员是 `crates/*`。`reference/` 是上游源码的本地副本，只供对照，被 workspace 排除，也在 `.gitignore` 里。

| crate | 作用 | 相对上游的改动 |
| --- | --- | --- |
| `clash-verge-config-render` | 把订阅配置、应用设置、覆写和脚本合成运行时配置 | 无 |
| `clash-verge-draft` | `Draft<T>`：已提交的数据加一份可选的草稿 | 无 |
| `clash-verge-profile` | 订阅索引的数据结构，已选节点的恢复计划，自动更新的调度规则 | 去掉桌面端相关部分 |
| `clash-verge-profile-script` | 用 boa_engine 校验和执行订阅的 JS 脚本 | 无 |
| `clash-verge-proxy-view` | 把内核返回的代理和代理集合整理成 `ProxyViewV1` | 去掉 Tauri 相关部分 |
| `clash-verge-runtime-bundle` | 处理代理集合和规则集合的文件路径冲突，定义 Geo 数据文件列表 | 无 |
| `clash-verge-subscription` | 解析订阅响应和响应头 | 无 |
| `clash-verge-task` | 重试、定时任务、倒计时 | 无 |
| `clash-verge-logging` | `logging!`、`logging_error!` 宏，日志分类 `Type`，`LogRing` | 去掉 flexi_logger 和 tracing，只依赖 parking_lot |
| `mihomo-api` | mihomo 控制接口的客户端 | 移植自 tauri-plugin-mihomo，去掉插件外壳和 TypeScript 绑定 |

workspace 的 lint 设置与上游一致，所以没改动的 crate 不需要调整就能通过检查。

下面三个 crate 的概念在后文反复出现，先说明。

### 4.1 `Draft<T>`

`Draft<T>` 保存一份已提交的数据和一份可选的草稿。它是写时复制的，读取方拿到的是 `Arc` 快照，不会被后续修改影响。

| 方法 | 作用 |
| --- | --- |
| `data_arc()` | 取已提交数据的快照 |
| `latest_arc()` | 有草稿取草稿，没有就取已提交数据 |
| `edit_draft(f)` | 修改草稿，没有草稿时先从已提交数据复制一份 |
| `apply()` | 把草稿提交 |
| `discard()` | 丢弃草稿 |
| `with_data_modify(f)` | 异步地替换已提交数据 |

`DraftTransaction::begin(vec![&a, &b])` 把多个 `Draft` 放进一个事务。事务结束时调用 `commit()` 一起提交，或调用 `rollback()` 一起丢弃。如果其中某个 `Draft` 已经被别的事务占用，`begin` 返回 `DraftBusy`。

界面读配置用 `data_arc()`，所以界面只看到已提交的值。后端在修改过程中用 `latest_arc()`，这样生成候选配置时能读到还没提交的改动。

### 4.2 配置渲染

`clash-verge-config-render` 的入口是：

```rust
render(profile, settings, dns_config, execute_script) -> RenderedConfig
```

它按固定顺序处理：

1. `apply_sequence_overrides`：应用订阅的 rules、proxies、proxy-groups 三类前置和追加项。
2. `merge_default_config`：合并应用的 Clash 设置（端口、外部控制、局域网连接等）。
3. `apply_builtin_scripts`：内置的增强脚本。
4. `use_tun`：TUN 设置。终端版的 `enable_tun_mode` 默认是关闭，界面没有提供开关。
5. `merge_dns_config`：启用 DNS 覆写时合并 `dns_config.yaml`。
6. `AuthoritativeFields::capture`：记下由应用设置接管的字段此刻的值。
7. 依次应用全局 Merge、全局 Script、订阅自己的 Merge、订阅自己的 Script。
8. `AuthoritativeFields::enforce`：把第 6 步记下的字段恢复原值。被脚本改过的键记入 `discarded_keys`。
9. `cleanup_proxy_groups`、`use_sort`：清理代理组里无效的成员，按固定顺序排列顶层键。

第 6 步和第 8 步保证脚本改不了由设置页管理的字段。例如用户在设置页改了混合端口，订阅脚本即使写了另一个端口也不会生效，界面会收到一条通知说明哪些键被忽略。

脚本执行器由调用方传入。本项目传的是 `clash_verge_profile_script::execute`。

### 4.3 `mihomo-api`

`Mihomo::local_socket(path)` 创建一个走 Unix 套接字的客户端。HTTP 请求用 reqwest 的 `unix_socket`，WebSocket 用 tokio-tungstenite 在 `UnixStream` 上握手。

- HTTP 方法：`get_version`、`get_proxies`、`select_node_for_group`、`unfixed_proxy`、`delay_proxy_by_name`、`healthcheck_node_in_provider`、`get_rules`、`update_proxy_provider`、`update_rule_provider`、`get_connections`、`close_connection`、`close_all_connections`、`get_base_config`、`patch_base_config`、`reload_config(force, path)`、`update_geo` 等。
- WebSocket 方法：`ws_traffic`、`ws_memory`、`ws_connections`、`ws_logs(level, on_message)`。每条消息调用一次回调，回调返回 `false` 时关闭连接。`disconnect(id, ..)` 主动关闭一条连接。

## 5. 基础设施

### 5.1 数据目录（`src/utils/dirs.rs`）

数据目录默认是 `~/.local/share/clash-verge-cli`，环境变量 `CLASH_VERGE_CLI_HOME` 可以改成别的位置。所有路径都由这个模块给出，其他代码不自己拼路径。

| 路径 | 内容 | 写入方 |
| --- | --- | --- |
| `bin/verge-mihomo`、`bin/verge-mihomo-alpha` | 正式版和预览版内核 | `feat::core_upgrade` |
| `geoip.metadb`、`GeoSite.dat` | GeoData | `feat::geodata`（`init` 子命令），没有时由内核下载 |
| `verge.yaml` | 本程序的设置（`IVerge`） | `IVerge::save_file` |
| `config.yaml` | Clash 基础设置（`IClashTemp`） | `IClashTemp::save_config` |
| `dns_config.yaml` | DNS 覆写的内容 | 设置页的 DNS 表单 |
| `profiles.yaml` | 订阅索引（`IProfiles`） | `config::profiles::save_profiles` |
| `profiles/` | 各订阅的文件 | 订阅的导入和更新 |
| `clash-verge.yaml` | 生成给内核的运行时配置 | `Config::write_runtime_file` |
| `clash-verge-check.yaml` | 校验用的临时文件，校验通过后删除 | `CoreConfigValidator` |
| `verge-mihomo.sock` | 内核的控制套接字 | 内核 |
| `clash-verge-cli.lock` | 单实例锁，内容是持有者的进程号和角色 | `utils::instance` |
| `edit/` | 编辑订阅文件时的工作副本，编辑结束后连同目录一起删除 | `tui::external` |
| `logs/latest.log` | 程序日志 | `utils::logger` |
| `logs/core.log` | 内核的标准输出和标准错误 | 内核 |
| `cache.db` 等 | 内核自己的缓存 | 内核 |

上游把内核放在应用可执行文件旁边。本项目把内核放进数据目录的 `bin/`，这样下载和升级内核不需要 root 权限。

### 5.2 其他模块

| 模块 | 作用 |
| --- | --- |
| `utils/logger.rs` | 程序日志，见第 12 节 |
| `utils/network.rs` | `NetworkManager`，基于 reqwest 和 rustls。`ProxyType` 有三种：`None` 直连，`Localhost` 经本机 Clash 的混合端口（地址和账号来自 `config::lan::local_proxy`），`System` 读取代理环境变量 |
| `utils/instance.rs` | 数据目录的单实例锁，见第 5.3 节 |
| `utils/netif.rs` | `interfaces()` 用 `getifaddrs` 列出网卡上的地址，不含回环和链路本地地址。`Prefix` 是 CIDR 网段，提供解析、取网络地址、判断包含 |
| `utils/help.rs` | YAML 读写，`mask_url` 和 `mask_err`（遮掩订阅链接里的令牌） |
| `utils/init.rs` | 首次启动时写出默认的 `config.yaml`、`verge.yaml`、`profiles.yaml`、`dns_config.yaml` |
| `utils/format.rs` | 流量、速度、时间的显示格式。按 1024 进位，保留三位有效数字 |
| `utils/tmpl.rs` | 新建订阅文件和增强项时用的模板 |
| `utils/singleton.rs` | `singleton!` 宏，给类型加上 `global()` |
| `process/mod.rs` | `AsyncHandler::spawn`、`spawn_blocking`。上游在这里包装 Tauri 的运行时，本项目换成 tokio |
| `constants.rs` | 默认端口、文件名、防抖时间、默认的延迟测试地址和超时 |

### 5.3 单实例锁（`utils/instance.rs`）

同一个数据目录同时只能有一个进程在写。两个界面进程会各自启动定时任务、各自改写 `profiles.yaml` 和 `clash-verge.yaml`，还会争抢同一个内核。

`instance::acquire(role)` 对 `<数据目录>/clash-verge-cli.lock` 加 `flock(LOCK_EX | LOCK_NB)`：

- 拿到锁时返回 `Acquired::Locked(InstanceLock)`，并把 `<进程号> <角色>` 写进文件。角色是 `tui`、`update` 或 `init`。
- 拿不到时返回 `Acquired::HeldBy(Holder)`，`Holder` 是从文件里读出的进程号和角色，只用来给用户看。

`flock` 的锁跟着打开的文件描述，进程退出时内核自动释放，包括被 `SIGKILL` 杀掉的情况。所以不需要清理陈旧的锁文件，文件里留着上一个持有者的进程号也没有影响。锁文件本身不删除，删除会让两个进程锁住不同的 inode。

`InstanceLock` 由 `main.rs` 持有到进程结束。几种角色碰到一起时的处理在 `cli.rs`：

| 已在运行 | 新启动 | 结果 |
| --- | --- | --- |
| 界面 | 界面 | 新的报错退出，退出码 1，提示用 `CLASH_VERGE_CLI_HOME` 指定别的数据目录 |
| 界面 | `update` | 新的打印说明后以 0 退出，订阅由界面里的定时任务更新 |
| `update` | 界面 | 新的最多等 120 秒（`UPDATE_WAIT`），每 200ms 重试一次 |
| `update` | `update` | 新的打印说明后以 0 退出 |
| `init` | 界面 | 新的报错退出，提示等初始化结束。不等待，因为下载内核可能要几分钟 |
| `init` | `update` | 新的打印说明后以 0 退出 |
| 界面、`update`、`init` | `init` | 新的打印说明后以 1 退出 |

内核进程不参与这把锁。它是否已在运行由 `/proc` 扫描和控制套接字判断，见第 7.3 节。

## 6. 配置状态（`src/config`、`src/enhance`）

### 6.1 四份配置

`Config` 是全局单例（`tokio::sync::OnceCell`），持有四个 `Draft`：

| 访问函数 | 类型 | 文件 | 内容 |
| --- | --- | --- | --- |
| `Config::clash()` | `Draft<IClashTemp>` | `config.yaml` | Clash 基础设置：模式、端口、外部控制、日志等级、隧道等 |
| `Config::verge()` | `Draft<IVerge>` | `verge.yaml` | 本程序的设置：使用哪个内核、各端口的开关、局域网连接的监听地址、DNS 覆写、延迟测试地址等 |
| `Config::profiles()` | `Draft<IProfiles>` | `profiles.yaml` | 订阅索引：订阅列表、当前订阅、每个订阅的已选节点 |
| `Config::runtime()` | `Draft<IRuntime>` | `clash-verge.yaml` | 生成的运行时配置 `config: Option<Mapping>`，以及这次生成时 DNS 覆写的状态 `dns_override` |

前三份是用户的输入，第四份是由前三份算出来的结果。`IVerge` 只保留了终端版用到的字段。`IVerge::VALID_CLASH_CORES` 是 `["verge-mihomo", "verge-mihomo-alpha"]`，对应正式版和预览版内核。

### 6.2 生成运行时配置

```mermaid
flowchart TD
    P["profiles.yaml 和当前订阅文件"] --> E
    C["config.yaml"] --> E
    V["verge.yaml"] --> E
    D["dns_config.yaml（启用 DNS 覆写时）"] --> E
    M["Merge、Script 和订阅的增强项"] --> E
    E["enhance::render_runtime_config"] --> R["clash_verge_config_render::render"]
    R --> S["resolve_provider_path_conflicts、sanitize_tunnels_proxy、apply_listen_addresses"]
    S --> RT["runtime 草稿"]
```

`Config::generate()` 是入口，步骤如下：

1. `enhance::render_runtime_config(profiles)` 收集输入：当前订阅的内容、各增强项、`IVerge` 和 `IClashTemp` 里的设置、DNS 覆写的状态。增强项由 `enhance/chain.rs` 读取，按文件的修改时间和大小缓存。
2. 调用第 4.2 节的 `render`。返回的 `discarded_keys` 不为空时发一条 `EnhanceDiscardedKeys` 通知。
3. `resolve_provider_path_conflicts` 处理代理集合和规则集合的文件路径。
4. `sanitize_tunnels_proxy`：隧道引用了不存在的代理或代理组时，去掉它的 `proxy` 字段，避免内核拒绝整份配置。
5. `lan::apply_listen_addresses`：局域网连接指定了监听地址时，为每个地址追加入站，见第 8.7 节。
6. 把结果写进 runtime 的草稿。此时还没有提交，也没有写文件。

相关的两个函数：

- `Config::runtime_config_yaml()` 把 runtime 序列化成 YAML。它按配置内容的哈希缓存结果，同一份配置只序列化一次。
- `Config::write_runtime_file(yaml)` 把 YAML 写进 `clash-verge.yaml`。

### 6.3 启动时的初始化

`Config::init_runtime_config()` 在启动时调用一次。它生成运行时配置，写文件，再交给内核校验。任何一步失败都调用 `CoreManager::use_default_config`：用 `config.yaml` 的内容作为最小配置写进 `clash-verge.yaml`，并发通知说明原因。这样即使当前订阅有问题，内核也能启动，用户可以在界面里换订阅。

### 6.4 锁

| 锁 | 位置 | 保护的范围 |
| --- | --- | --- |
| `CONFIG_WRITE_LOCK` | `config/config.rs`，经 `Config::lock_config_write()` 获取 | 涉及 clash、verge、runtime 草稿的事务 |
| `PROFILE_WRITE_LOCK` | `config/profiles.rs` | 订阅索引的修改：切换、删除、DNS 覆写 |
| `config_update_in_progress` | `CoreManager` 的 `AtomicBool` | 同一时刻只有一次配置更新 |
| `lifecycle_lock` | `CoreManager` 的 tokio `Mutex` | 内核的启动、停止、重启 |

获取顺序是固定的：`PROFILE_WRITE_LOCK` → `CONFIG_WRITE_LOCK` → `config_update_in_progress` → `lifecycle_lock`。`config_update_in_progress` 不会等待：已经有更新在进行时，新的请求直接得到 `Busy` 或错误。

### 6.5 订阅（`profiles.rs`、`prfitem.rs`）

`profiles.rs` 负责订阅索引的读写：`load_profiles`、`save_profiles`、`create_profile`、`append_profile`、`patch_profile_item`、`save_remote_refresh` 等。

`prfitem.rs` 负责订阅内容的获取：

- `download_subscription(url, options, proxy)` 下载订阅。
- `build_remote_profile` 用下载结果构造一个新的订阅项。
- `prepare_remote_refresh` 用下载结果准备对已有订阅的更新。

响应头（`Subscription-Userinfo`、更新间隔、文件名等）由 `clash-verge-subscription` 的 `decode_subscription` 解析。

### 6.6 已选节点的恢复

用户在代理组里选的节点保存在 `profiles.yaml` 里每个订阅的 `selected` 字段。内核重启或换订阅后，这些选择要重新应用到内核。

这件事由一个常驻任务完成。任务通过 `watch` 通道接收请求，每个请求带一个 generation 计数。新的请求到来时计数加一，正在执行的旧请求在每一步之前检查计数，发现自己过期就停止。这保证了旧的恢复不会覆盖用户刚做的选择。

| 函数 | 调用时机 |
| --- | --- |
| `restore_selected_nodes()` | 内核启动后。它等待第一轮恢复，最多 3 秒（`SELECTED_NODES_FIRST_PASS_BUDGET`）。代理集合还没加载完的节点在后台继续重试，最多 30 秒 |
| `activate_selected_nodes()` | 切换订阅成功后。它还会清理 `selected` 里已经失效的记录 |
| `supersede_selected_activation()` | 用户手动选节点后，或删除当前订阅触发配置更新时，取消正在进行的恢复 |
| `record_selected_node`、`forget_selected_node` | 用户选了节点或取消固定后，更新 `selected` |

恢复计划（哪些组要设成哪个节点）由 `clash-verge-profile` 的 `selected_nodes` 模块计算，这部分是纯函数。

`leave_default_global_exit()` 处理一个特殊情况：切到全局模式时，如果 GLOBAL 组还指向内置的 DIRECT 或 REJECT，就把它挪到第一个代理组，否则全局模式等于直连。

### 6.7 DNS 覆写（`dns.rs`）

DNS 覆写按订阅独立保存，存在 `IVerge::profile_dns_settings` 里，键是订阅的 uid。

订阅自己带有 DNS 配置（`proxy-server-nameserver`、`proxy-server-nameserver-policy`、`nameserver-policy` 三个字段之一不为空）时，启用覆写需要用户确认。确认时记下这三个字段的 SHA-256 摘要。之后订阅更新，如果这些字段变了，摘要对不上，覆写会自动关闭，界面收到 `DnsOverrideAutoDisabled` 通知。`DnsOverrideState` 记录每次生成时的判断结果，`Config::sync_dns_override()` 把结果写回 `IVerge`。

### 6.8 文件快照（`snapshot.rs`）

`capture_config_files()` 读取 `config.yaml`、`verge.yaml`、`clash-verge.yaml` 的当前内容，`restore_files()` 把它们写回去。原来不存在的文件在恢复时会被删除。修改设置的流程用它在失败时恢复文件。

## 7. 内核控制（`src/core`）

### 7.1 `Handle` 和通知通道

上游的 `Handle` 包着 Tauri 的 `AppHandle`，用来发事件、操作窗口。本项目的 `Handle` 只剩三样东西：

- `Handle::mihomo()`：全局的 `Mihomo` 客户端，指向控制套接字。
- `Handle::global().is_exiting()` 和 `set_is_exiting()`：退出标记。后台任务和配置更新看到它就停手。
- `Handle::notice(status, message)`、`Handle::refresh_clash()`：发通知。

`core/notify.rs` 是后端到界面的通道，代替上游的 Tauri 事件。它是一个进程内的无界 mpsc 通道：

```rust
pub enum BackendEvent {
    Notice { status: NoticeStatus, message: String },
    Refresh(Refresh),
}
pub enum Refresh { Clash, Verge, Profiles, Proxies }
```

`NoticeStatus` 有 16 个变体，对应上游的通知类型，例如 `CoreExited`、`ConfigValidateError`、`UpdateWithClashProxy`。后端只发出状态和原始消息，中文文案由界面的 `tui/notice.rs` 生成。`take_receiver()` 只能成功一次，界面启动时取走接收端。

### 7.2 `CoreManager`

`CoreManager` 是全局单例，记录内核的状态：

| 字段 | 含义 |
| --- | --- |
| `running_mode` | `Sidecar`（内核由本程序管理并在运行）或 `NotRunning` |
| `started_at` | 内核的启动时间，用于显示运行时长 |
| `sidecar` | 当前内核进程的 pid、generation，以及用来等待它退出的 `watch` 接收端 |
| `core_readiness_state` | 一个 `AtomicU64`。最低位表示内核已就绪，其余位是 generation。每次内核就绪时 generation 加一 |
| `startup_error` | `Option<CoreFailure>`，上一次启动失败（`StartFailed`）或意外退出（`Exited`）的原因。内核再次启动成功时清空 |
| `config_update_in_progress`、`lifecycle_lock` | 见第 6.4 节 |

上游还有服务模式（由系统服务启动内核）。本项目只保留 sidecar 一种方式。

generation 用来区分“哪一个内核进程”。监视任务报告某个进程退出时带着它的 generation，`CoreManager` 只在这个 generation 仍是当前值时才处理。这样旧进程的退出消息不会把刚启动的新进程标记成已停止。

### 7.3 启动内核

`start_core()` 先占用 `config_update_in_progress`，再拿 `lifecycle_lock`，然后执行 `start_core_by_sidecar()`：

```mermaid
flowchart TD
    A["等上一个内核进程退出"] --> B{"/proc 里有用同一个套接字启动的内核？"}
    B -- "有，且 API 有响应" --> C["接管：记录 pid，每 500ms 检查它是否还在"]
    B -- "有，但 API 无响应" --> K["终止它"] --> D
    B -- "没有" --> D{"内核文件存在？"}
    D -- "否" --> E["返回 CoreMissing，界面询问是否下载"]
    D -- "是" --> F["Config::generate_file 写出 clash-verge.yaml"]
    F --> G["新建并清空 logs/core.log"]
    G --> H["启动内核进程：umask 077、setsid，输出重定向到 core.log"]
    H --> I["后台任务等待进程退出"]
    I --> J{"30 次以内 API 探测成功？"}
    J -- "是" --> L["core_started，恢复已选节点"]
    J -- "否" --> M["终止进程，错误里附上 core.log 最后 12 行"]
    C --> N["core_started"]
```

几个细节：

- **接管**（`adopt_running_core`）。`find_core_by_socket` 扫描 `/proc`，只认当前用户的进程，并且要求命令行里 `-ext-ctl-unix` 的参数与套接字路径完全一致。这样不会误认别的 mihomo 进程。
- **启动命令**是 `verge-mihomo -d <数据目录> -f <数据目录>/clash-verge.yaml -ext-ctl-unix <数据目录>/verge-mihomo.sock`。
- **`pre_exec`** 里做两件事。`umask(0o077)` 让内核创建的套接字和缓存只有当前用户能读。`setsid()` 让内核进入独立的会话，终端关闭时的 `SIGHUP` 不会带走它。
- **就绪探测**用 `get_version`。每次间隔 100ms（`SIDECAR_READINESS_INTERVAL`），单次超时 400ms，最多 30 次。
- **`cache.db`**。启动前检查数据目录里的 `cache.db`，当前用户写不了就删掉它，否则内核会启动失败。

### 7.4 内核退出

内核进程退出有两种情况。

**主动停止**（`stop_core_by_sidecar`）。先把进程记录从 `sidecar` 会话里取走，再发 `SIGTERM`，等最多 5 秒（`SIDECAR_EXIT_TIMEOUT`）。超时就发 `SIGKILL` 再等。因为记录已经取走，监视任务随后报告的退出不会被当成崩溃。

**意外退出**（`sidecar_terminated`）。监视任务发现进程退出后调用它。它检查 generation 是否仍是当前值，是的话把状态改为 `NotRunning`，记下 `CoreFailure::Exited`（附上 core.log 最后 12 行），发 `CoreExited` 通知和 `Refresh::Clash`。界面在状态行显示这条通知，设置页在内核的开关旁显示原因。本项目不会自动重启崩溃的内核，由用户在设置页手动启动。

其他操作：

- `restart_core()`：在同一把 `lifecycle_lock` 里先停后启。
- `change_core(core)`：切换正式版和预览版。先检查内核文件存在，改 `verge.yaml`，再走一次配置更新，让新内核校验当前配置。调用方随后重启内核。
- `trim_core_log()`：`logs/core.log` 超过 8 MB 时清空。内核以追加方式打开这个文件，清空后它会接着从文件开头写。界面每分钟调用一次。

### 7.5 配置更新管线（`manager/config.rs`）

所有会改变运行时配置的操作最后都走这条管线：

```mermaid
flowchart TD
    A["占用 config_update_in_progress"] -- "已被占用" --> B["返回 Busy"]
    A --> C["在 runtime 草稿上开事务"]
    C --> D["Config::generate 写入草稿"]
    D -- "生成失败" --> X["返回 Invalid，草稿随事务丢弃"]
    D --> E["runtime_config_yaml 序列化一次"]
    E --> F["CoreConfigValidator 用内核 -t 校验这份 YAML"]
    F -- "不通过" --> X
    F -- "通过" --> G["write_runtime_file 把同一份 YAML 写进 clash-verge.yaml"]
    G --> H{"内核在运行？"}
    H -- "否" --> J["提交事务"]
    H -- "是" --> I["PUT /configs?force=true 让内核重载"]
    I -- "成功" --> J
    I -- "失败" --> R["重启内核"]
    R -- "成功" --> J
    R -- "失败" --> Y["回滚事务，返回错误"]
```

对应的函数：

| 函数 | 作用 |
| --- | --- |
| `update_config_with_force(force)` | 入口。`force` 为假时带 300ms 防抖（`CONFIG_UPDATE_DEBOUNCE`） |
| `update_config_forced()` | `force` 为真的简写 |
| `update_config_checked()` | 同上，但把不通过的结果转成 `Err` |
| `update_config_in_patch(guard)` | 调用方已经占用了 `config_update_in_progress` 时使用，见第 8.1 节 |
| `update_config_forced_with_profiles(candidate, rollback)` | 用一份候选的订阅索引生成配置。失败时用 `rollback` 重新生成，把内核恢复到原来的订阅 |
| `perform_config_update` | 开事务，生成 |
| `validate_and_apply_draft` | 序列化、校验、写文件、应用 |
| `apply_config`、`reload_or_restart` | 内核未运行时只落盘。运行时先重载，失败则重启 |
| `reload_config` | 调内核的 `PUT /configs?force=true`。运行时配置带有局域网追加的入站时，先把内核的 `allow-lan` 设为 `false`，原因见第 8.7 节 |

结果用 `ValidationOutcome` 表示：`Valid`、`Invalid`（带错误类别和消息）、`Busy`、`Skipped { reason }`（正在退出或被防抖跳过）。

这条管线保证两件事：

- 校验和应用用的是同一次序列化得到的字节。内核不会加载没通过校验的内容。
- 校验不通过时，runtime 草稿被丢弃，`clash-verge.yaml` 没有被改写，内核继续用原来的配置。

### 7.6 校验（`validate.rs`）

`CoreConfigValidator::validate_config_outcome_with(yaml)` 的做法：

1. 计算指纹。指纹包含 YAML 内容、内核名称、内核文件的大小和修改时间、各 Geo 数据文件的大小和修改时间。
2. 指纹与 `LAST_VALIDATED` 相同就直接返回 `Valid`，不启动子进程。
3. 否则把 YAML 写进 `clash-verge-check.yaml`，运行 `内核 -t -d <数据目录> -f clash-verge-check.yaml`。
4. 进程退出码非零，或标准错误里出现 `FATA`、`fatal`、`Parse config error` 等关键字，就判为不通过，并把内核的输出作为错误消息。
5. 通过后记下指纹，删除临时文件。

指纹里包含内核文件和 Geo 数据，所以升级内核或更新 Geo 数据后会重新校验。

`validate_config_file_outcome` 用来校验单个订阅文件：Merge 文件只检查 YAML 语法，脚本文件用 `clash-verge-profile-script` 检查，其他文件交给内核。

## 8. 用例（`src/feat`）

`src/feat` 里每个公开函数对应界面上的一个操作。它们组合 `src/config` 和 `src/core`，负责事务、回滚和通知。界面不直接修改草稿。

局域网设置没有单独的 `feat` 文件：数据模型在 `config/lan.rs`，保存走 `patch_clash_and_verge`，见第 8.7 节。

少数简单的操作不经过 `src/feat`，由 `tui/actions.rs` 直接调用：切换内核（`CoreManager::change_core` 加 `restart_core`），以及关闭连接、更新代理集合和规则集合、节点延迟测试、更新 GeoData 这几个只需要一次内核 API 调用的操作。

| 文件 | 公开函数 | 作用 |
| --- | --- | --- |
| `config.rs` | `patch_clash`、`patch_verge`、`patch_clash_and_verge` | 修改 Clash 设置或本程序的设置，或在一个事务里两者都改 |
| `profile_file.rs` | `locate`、`read`、`save` | 读取和保存订阅目录里的文件，见第 8.6 节 |
| `ports.rs` | `save_proxy_ports` | 保存端口设置 |
| `dns.rs` | `set_dns_override` | 开关当前订阅的 DNS 覆写 |
| `profile.rs` | `import_profile`、`switch_profile`、`update_profile`、`update_profile_with`、`edit_profile`、`delete_profile`、`enhance_profiles`、`switch_proxy_node` | 订阅和节点的操作 |
| `subscription.rs` | `update_profile(uid, option, is_manual_trigger)` | 下载并保存订阅的新内容 |
| `timer.rs` | `start`、`refresh`、`next_update_time`、`due_profiles` | 订阅的自动更新 |
| `clash.rs` | `start_clash_core`、`stop_clash_core`、`restart_clash_core`、`change_clash_mode`、`test_delay` | 内核的启停、代理模式、网站延迟测试 |
| `core_upgrade.rs` | `install_or_upgrade`、`install_with`、`upgrade_core`、`installed_core_version`、`core_label` | 下载和升级内核 |
| `geodata.rs` | `FILES`、`existing`、`download` | 下载 GeoData，只有 `init` 子命令用，见第 8.9 节 |
| `app_upgrade.rs` | `current_version`、`check`、`upgrade` | 检查并升级程序自身，见第 8.10 节 |
| `proxy_view.rs` | `load_proxy_view` | 把内核的代理数据整理成 `ProxyViewV1` |
| `validate.rs` | `handle_validation_notice` | 把校验结果转成通知 |

### 8.1 修改设置（`config.rs`）

`patch_clash(&Mapping)`、`patch_verge(&IVerge)` 和 `patch_clash_and_verge(&Mapping, &IVerge)` 共用一个 `apply` 流程。最后一个在 clash、verge、runtime 三个草稿上开事务，两个文件都保存，副作用取两边较强的那个（`Effect::stronger`）。先根据改动的字段决定副作用 `Effect`：

| `Effect` | 触发条件 | 动作 |
| --- | --- | --- |
| `Nothing` | `IVerge` 里不影响内核的字段，例如程序日志等级、延迟测试地址 | 只保存文件 |
| `ClashConfig` | 大多数 Clash 设置，以及 `enable_tun_mode`、`enable_builtin_enhanced`、`lan_bind_addresses` | 重新生成运行时配置，让内核重载 |
| `RestartCore` | `secret`、`external-controller`，各监听端口及其开关，`enable_external_controller` | 重新生成运行时配置，重启内核 |

外部控制器的地址和密钥内核只在启动时读取，所以需要重启。`verge_effect` 用完整的结构体解构来判断，没有用 `..`。以后给 `IVerge` 加字段时，编译器会要求在这里决定它的副作用。

流程如下：

1. 拿 `CONFIG_WRITE_LOCK`，占用 `config_update_in_progress`。
2. 在相关的草稿上开事务（clash 或 verge，加上 runtime）。
3. `capture_config_files()` 保存三份文件的快照。
4. 把改动写进草稿。
5. 按 `Effect` 执行：`ClashConfig` 调 `update_config_in_patch`，`RestartCore` 重新生成配置并重启内核。
6. 保存 `config.yaml` 或 `verge.yaml`。
7. 成功则提交事务，发 `Refresh` 通知。

第 5 步或第 6 步失败时，事务回滚，文件用快照恢复。有一个例外：如果内核已经加载了新的运行时配置（例如重启成功了但保存文件失败），`clash-verge.yaml` 不恢复，因为它反映的是内核的真实状态。

### 8.2 保存端口（`ports.rs`）

端口设置单独处理，因为它同时改 `config.yaml` 和 `verge.yaml`，并且端口可能被别的程序占用。`save_proxy_ports(settings)` 的步骤：

1. 校验输入（范围、互相不重复）。
2. 在 clash、verge、runtime 三个草稿上开事务，写入新端口，生成候选配置。
3. 探测占用：对候选配置里新增的监听端口尝试 TCP 绑定。内核正在使用的端口不算冲突。绑定的地址来自 `lan::listen_addresses`：只监听回环时是 `127.0.0.1`，全部地址时是 `0.0.0.0`，指定地址时是 `127.0.0.1` 加上各个指定的地址，逐个尝试。有冲突就返回 `Conflict { port }`。
4. 内核校验候选配置。
5. 保存文件快照，写 `clash-verge.yaml`，重启内核。
6. 保存 `config.yaml` 和 `verge.yaml`，提交事务。

任何一步失败都回滚草稿和文件。重启失败时会再探测一次端口，如果是端口在重启期间被占用，同样返回 `Conflict`，界面显示“端口 N 已被占用”。

### 8.3 订阅（`profile.rs`、`subscription.rs`）

**导入**（`import_profile`）。输入不含 `://` 且是本机存在的文件时，按本地 YAML 文件导入。否则按链接导入：先直连下载，失败后经本机 Clash 代理重试一次。导入的是第一个订阅时，它自动成为当前订阅，并让内核加载。

**切换**（`switch_profile`）：

1. 用一个原子标记防止并发切换，拿 `PROFILE_WRITE_LOCK`。
2. 在 profiles 草稿里把当前订阅改成目标。
3. 调 `update_config_forced()` 走第 7.5 节的管线。
4. 通过：提交草稿，保存 `profiles.yaml`，调 `activate_selected_nodes()` 恢复这个订阅的已选节点。
5. 不通过：丢弃草稿，恢复原来的订阅，发校验失败的通知。内核一直在用原来的配置。

**更新**（`subscription::update_profile`）。下载用三种方式依次尝试：订阅自己配置的方式、本机 Clash 代理、环境变量里的代理。用后两种方式成功时发 `UpdateWithClashProxy` 通知。下载成功后保存内容。如果更新的是当前订阅，再走一次配置更新管线。

**删除**（`delete_profile`）。删除的是当前订阅时，用 `update_config_forced_with_profiles` 先让内核换到新的当前订阅，成功后才保存索引并删除文件。

**选节点**（`switch_proxy_node(group, proxy, unfix)`）。调内核 API 选择节点或取消固定，再把选择记进 `profiles.yaml`。保存失败只记日志，因为内核里的选择已经生效。设置了“自动关闭连接”时，关闭还在走旧节点的连接。

### 8.4 自动更新（`timer.rs`）

`timer::start()` 启动一个后台任务，每 60 秒检查一次哪些远程订阅到期。到期的判断由 `clash-verge-profile` 的 `SubscriptionSchedule::for_profile` 完成，依据是订阅的更新间隔和上次更新时间。

- `refresh()` 在订阅列表或更新间隔变化后调用，立刻唤醒任务重新检查。
- `NEXT_ATTEMPT` 记录每个订阅下一次允许尝试的时间。更新失败时订阅的“上次更新时间”不变，没有这个记录就会每分钟重试一次。
- 每次更新后发 `Refresh::Profiles`，界面据此刷新。
- `due_profiles()` 返回当前到期的订阅。定时任务和 `update` 子命令共用它，所以两者对“到期”的判断相同。

定时任务只存在于界面进程里。界面退出后它就停了，内核继续使用最后一份配置。界面没开时的更新由第 8.8 节的子命令负责。

上游用延时队列（`tokio_util` 的 `DelayQueue`）给每个订阅单独排期。本项目改成一个任务每分钟轮询。更新间隔以分钟为单位，这个精度够用，也少一个依赖。

### 8.5 内核升级（`core_upgrade.rs`）

`install_with(core, plan)` 既用于首次安装，也用于升级。`InstallPlan` 有三项：

| 字段 | 含义 | 界面（`install_or_upgrade`） | `init` 子命令 |
| --- | --- | --- | --- |
| `force` | 已经是最新版本时也重新下载 | 由调用方给出 | `--force` |
| `routes` | 依次尝试的下载途径 | 本机 Clash 代理、环境变量里的代理、直连 | 环境变量里有代理就只用它，否则只直连 |
| `activate` | 换上新内核后让它运行起来 | 是 | 否，只换文件 |

步骤：

1. 读已安装内核的版本（运行 `内核 -v`）。读不出来就当作未安装。
2. 查最新版本。按 `routes` 的顺序尝试，记下能连通的那种方式。返回的版本字符串要通过格式检查，防止把错误页面当成版本号。
3. 版本相同且 `force` 为假时直接返回。
4. 用第 2 步的方式下载 `.gz` 包，大小上限 64 MB。
5. `stage_core`：在内核文件旁边创建一个临时文件，解压，设为可执行，`sync`，然后运行它读版本。版本与预期不符就放弃。
6. 给旧内核建一个硬链接作为回滚点。
7. `rename` 把临时文件换到正式位置。这一步是原子的。
8. `activate` 为真且升级的是正在使用的内核时：内核在运行就重启；首次安装就补做 `init_runtime_config()` 再启动。用户主动停掉的内核升级后保持停止。`activate` 为假时跳过这一步，正在运行的内核继续执行旧文件，下次重启后用上新的。
9. 第 7 步或第 8 步失败时，如果新文件没有就位，或者原本在运行的内核没能起来，就把硬链接 `rename` 回正式位置。后一种情况再用旧内核重启一次。新内核已经启动成功之后的失败不回滚文件。

不原地覆盖的原因：正在运行的内核还在执行旧文件，直接写它会失败或损坏进程。`rename` 只换目录项，旧进程继续用旧的 inode。

支持的架构：x86_64（下载 `amd64-v2` 构建）、x86、aarch64、arm（`armv7`）、riscv64、loongarch64。

### 8.6 订阅文件的读取和保存（`profile_file.rs`）

订阅目录里有六种文件，都是订阅索引里的一个条目，用 uid 定位：

| 条目类型 | 内容 | 来源 |
| --- | --- | --- |
| `remote`、`local` | 订阅的配置文件 | 导入时创建 |
| `merge` | 扩展覆写配置 | 每个订阅一份，uid 记在订阅的 `option.merge` |
| `script` | 扩展脚本 | 每个订阅一份，uid 记在 `option.script` |
| `rules`、`proxies`、`groups` | 规则、节点、代理组的增删列表（`prepend`、`append`、`delete`） | 每个订阅各一份 |

另有两个全局条目，uid 固定为 `Merge` 和 `Script`，对所有订阅生效，由 `Config::init_config_before_window()` 保证存在。

`locate(uid)` 返回文件的路径和种类。文件名必须是单个文件名，`validate_profile_file` 拒绝带目录的名字，所以改不到订阅目录之外。`read` 读出内容，文件不存在时当作空文件。

`save(uid, content)` 移植自上游的 `cmd/save_profile.rs`：

1. 拿 `PROFILE_WRITE_LOCK`。
2. 结构检查。增删列表必须能解析成 `SeqMap`，覆写配置的最外层必须是映射或空。内核会静默忽略格式不对的增强文件，所以这一步要在写入之前拦下来。
3. 读出原内容，写入新内容。
4. 校验文件。覆写配置和增删列表只查语法，订阅文件交给内核检查，脚本由 `clash-verge-profile-script` 检查语法和 `main` 函数。
5. 文件影响当前运行时配置时，调 `update_config_forced()` 走第 7.5 节的管线，让内核应用。
6. 第 4 步或第 5 步没通过就把文件恢复成原内容，原因经通知通道发给界面。

“影响当前运行时配置”指：文件是当前订阅本身，是当前订阅引用的五个增强文件之一，或者是全局的 `Merge`、`Script`。最后一条上游没有，因为全局项在渲染时总会应用。没有当前订阅时任何文件都不触发内核重新加载。

上游保存前会做一次自动备份，本项目没有移植。

### 8.7 局域网设置（`config/lan.rs`）

上游只有 `allow-lan` 一个开关。本项目按 mihomo 的通用配置补全了监听地址、来源限制和代理验证：

| `LanSettings` 的字段 | 保存位置 |
| --- | --- |
| `allow_lan` | `config.yaml` 的 `allow-lan` |
| `listen`：`All` 或 `Addresses(Vec<IpAddr>)` | `verge.yaml` 的 `lan_bind_addresses`。空列表表示全部地址 |
| `allowed`、`disallowed` | `config.yaml` 的 `lan-allowed-ips`、`lan-disallowed-ips` |
| `accounts` | `config.yaml` 的 `authentication`，每项是 `用户名:密码` |
| `skip_local_auth`、`skip_extra` | `config.yaml` 的 `skip-auth-prefixes` |

**原则：代理端口始终在 `127.0.0.1` 上监听，开启局域网连接是增加监听地址。**本程序自己也是代理端口的客户端（订阅经代理更新、出口 IP 查询、网站测试、内核下载的重试），本机上的其他程序也习惯用 `127.0.0.1`，所以回环地址不能因为局域网设置而连不上。

内核对这些配置项的处理决定了实现方式（以下行为都在虚拟机里用真实内核确认过，代码见 `reference/mihomo/`）：

- `allow-lan: false` 时默认监听固定在 `127.0.0.1`，`bind-address` 不起作用。
- `allow-lan: true` 且 `bind-address` 是 `*` 时监听所有地址。
- `allow-lan: true` 且 `bind-address` 是单个 IP 时只监听那个 IP，`127.0.0.1` 连不上。`bind-address` 只能填一个值。所以“指定地址”不能用它实现。
- `listeners` 里的入站可以和默认监听用同一个端口，只要地址不同。多个地址、IPv6 地址都可以。`mixed`、`socks`、`http`、`redir`、`tproxy` 五种类型与五个端口配置项一一对应。
- 没有自己的 `users` 的入站共用默认的验证库，`lan-allowed-ips`、`lan-disallowed-ips`、`authentication`、`skip-auth-prefixes` 对它同样生效（`listener_http_server.go` 里的 `store == authStore.Default` 分支）。
- `lan-allowed-ips` 不含回环网段时，回环来源也被拒绝。设了 `authentication` 后回环来源也要验证，除非 `skip-auth-prefixes` 包含它。
- 热重载时 `listeners` 的增删立即生效。但内核先建 `listeners` 里的入站，再重建默认监听。默认监听如果还占着 `0.0.0.0`，新增的入站绑定失败，内核只记一条错误日志，重载仍然返回成功。
- 入站绑定失败（例如本机没有这个地址）不影响其他入站和默认监听。

据此，两种监听范围在运行时配置里的写法是：

| 监听范围 | 运行时配置 |
| --- | --- |
| 全部地址 | `allow-lan: true`、`bind-address: "*"`，没有追加的入站 |
| 指定地址 | `allow-lan: false`，每个地址上每个已启用的端口各有一个入站，名称是 `clash-verge-cli-lan-<类型>-<地址>` |

`config.yaml` 里的 `allow-lan` 始终是用户的选择。“指定地址”时运行时配置里的 `allow-lan: false` 是生成时改写的，不落回 `config.yaml`。监听地址存在 `verge.yaml` 而不是 `config.yaml` 的 `listeners` 里，原因是 `merge_default_config` 对顶层键是整体覆盖，写在 `config.yaml` 里会冲掉订阅自己的 `listeners`。

模块里的函数：

- **`selected_addresses(config, verge)`** 给出用户指定的地址。`lan_bind_addresses` 存在时以它为准；不存在时沿用旧版本写在 `bind-address` 里的单个地址。回环地址和未指定地址（`0.0.0.0`、`::`）被忽略：前者本来就在监听，后者等于全部地址。
- **`apply_listen_addresses(config, addresses)`** 在 `Config::generate_with_profiles` 的最后一步调用，也在 `use_default_config` 里调用。`allow-lan` 为真且有指定地址时，把 `allow-lan` 改成 `false` 并追加入站；其他情况只清掉以前追加的入站。名称不以 `clash-verge-cli-lan-` 开头的入站不动。它在渲染之后执行，所以 `clash-verge-config-render` 不需要改动，扩展脚本也改不掉追加的入站。
- **`adds_listeners(config)`** 判断运行时配置里有没有追加的入站。`CoreManager::reload_config` 发现有时，先用 `PATCH /configs` 把内核的 `allow-lan` 设为 `false`，让默认监听回到 `127.0.0.1`，再重载。这是针对上面“先建入站、再重建默认监听”的顺序问题。没有这一步，从“全部地址”切到“指定地址”时第一次重载会绑定失败。冷启动没有这个问题。
- **`listen_addresses(config)`** 按运行时配置给出内核会绑定的地址。`feat/ports.rs` 探测端口冲突时逐个地址尝试绑定。本机没有的地址（`AddrNotAvailable`）不算冲突。
- **`added_mixed_listeners(config)`** 给出追加的混合端口入站应该监听的地址。`tui/actions.rs` 的 `save_lan` 保存后逐个连一次。连不上的地址在结果里列出来：“设置已保存，但内核没能在这些地址上监听”。这是因为绑定失败时内核不报错，只能事后核对。
- **`clash_patch()`** 生成要写进 `config.yaml` 的六个键。`bind-address` 固定写 `*`。限制了来源时自动加入 `127.0.0.0/8` 和 `::1/128`。开了“本机免验证”时，把同样的网段写进 `skip-auth-prefixes`。清空的设置写成 mihomo 的默认值，因为 `patch_config` 只会插入键，不会删除。
- **`verge_patch()`** 生成要写进 `verge.yaml` 的字段。全部地址写成空列表，覆盖掉之前选过的地址。
- **`LanSettings::read(config, verge)`** 读回时去掉自动加入的网段，表单里只显示用户自己填的部分。旧版本自动加入的监听地址 `/32` 也一并去掉。
- **`validate()`** 拒绝包含 `127.0.0.1` 的禁止网段、不成对的用户名和密码、带冒号的用户名，以及“指定地址”却一个地址也没选。
- **`local_proxy()`** 给出程序连接自己代理端口时用的地址和账号。地址是 `127.0.0.1`，配置了账号就带上。`utils/network.rs` 的 `ProxyType::Localhost` 和 `feat/clash.rs` 的网站测试都用它。

`local_proxy()` 读的是运行时配置，不是 `config.yaml`。原因是来源限制、代理验证和 `bind-address` 这几个键不在 `clash-verge-config-render` 的 `CONTROL_PLANE_KEYS` 里，订阅的扩展覆写配置或扩展脚本可以改写它们。扩展把 `bind-address` 改成单个地址、同时监听范围是“全部地址”时，内核不再监听回环地址，`local_proxy()` 这时改用那个地址。没有把这些键加进 `CONTROL_PLANE_KEYS` 是为了让这个 crate 保持与上游一致。代价是设置页显示的是保存的值，被扩展改写后与实际不符，这时要看“当前配置”。

保存是 `feat::config::patch_clash_and_verge(&settings.clash_patch(), &settings.verge_patch())`：在一个事务里同时改 `config.yaml` 和 `verge.yaml`，副作用是 `ClashConfig`，即重新生成配置并让内核重载，不重启内核。

### 8.8 `update` 子命令（`src/cli.rs`）

`clash-verge-cli update` 做的事与定时任务相同，做完就退出，供 systemd 定时器或 cron 周期性地运行。`update --all` 更新全部远程订阅，等同于在界面里按“更新全部”。

1. `instance::acquire(Role::Update)`。拿不到锁就打印说明并以 0 退出，不算失败。
2. 初始化日志和配置，与界面启动的前三步相同。
3. 算出要更新的订阅：`--all` 是全部远程订阅，否则是 `timer::due_profiles()` 里到期的那些。没有就退出。
4. `CoreManager::attach_running_core()`。数据目录的套接字上有内核在运行就接管它，没有也不启动。
5. 逐个调 `subscription::update_profile(uid, None, all)`。接管了内核时，当前订阅更新后会走配置更新管线，内核立即用上新配置。没有内核时只保存到磁盘，下次启动内核时生效。
6. 等 `Config::sync_dns_override()` 做完，刷新日志，退出。有订阅失败时退出码是 1。

`attach_running_core` 和界面启动时的接管用的是同一个 `adopt_running_core`，它的结果是 `Adoption::{Adopted, NoCore, Unresponsive(pid)}`。界面启动时碰到没有响应的内核会终止它再启动一个新的。`update` 不这样做，它只报告错误并改为只保存到磁盘，因为一个定时运行的命令不应该重启用户的内核。

这个命令不需要终端，输出是普通的文本行，适合进 journal。

### 8.9 `init` 子命令（`src/cli.rs`、`feat/geodata.rs`）

`clash-verge-cli init` 把一个空的数据目录准备到可以直接启动界面的程度，然后退出。它用在脚本里，或者要先指定代理再下载内核的时候。界面首次启动时也会建好配置并询问是否下载内核，所以 `init` 不是必需的。

1. `instance::acquire(Role::Init)`。拿不到锁就打印说明并以 1 退出。
2. 记下哪些配置文件还不存在，然后做与界面启动相同的 `init_config()` 和 `init_config_before_window()`。已有的文件不动，输出里列出这次新写的文件。
3. 决定下载途径。`network::environment_proxy_label()` 按 `https_proxy`、`all_proxy`、`http_proxy` 的顺序找代理（大写的写法也认）。找到了就是 `[ProxyType::System]`，否则是 `[ProxyType::None]`。输出里显示的代理地址去掉了用户名和密码。
4. 当前选用的内核已经安装且没有 `--force` 时跳过；否则调 `core_upgrade::install_with`，`activate` 为假。先调一次 `attach_running_core()`，只为了在内核正在运行时提示“新的内核文件在下次重启内核后生效”。
5. 对 `geodata::FILES` 里的每个文件：数据目录里已经有就跳过，否则下载。
6. 任何一项下载失败都继续做完其余的，最后以 1 退出，并提示怎样设置代理。重新运行时已完成的部分会跳过。

**为什么设置了代理就不回退到直连**。用户设置代理通常是因为直连不通，或者不想让流量直接出去。代理不可用时悄悄改成直连，前一种情况只是多等一次超时，后一种情况违背了用户的意图。所以 `init` 只走一条路，失败就报告。界面里安装内核时的三种途径依次尝试（第 8.5 节）是另一种场景：那时内核可能已经在运行，经它的代理端口下载是最可能成功的途径。

**SOCKS 代理**。`reqwest` 开了 `socks` 特性，所以 `all_proxy=socks5://…` 可用。这个特性上游没有开。

**GeoData**（`feat/geodata.rs`）。上游把 `Country.mmdb`、`ASN.mmdb`、`geoip.dat`、`geosite.dat` 打包在安装包里，启动时复制到数据目录。本项目没有安装包，改为在 `init` 时下载，并且只下载 mihomo 默认配置会用到的两个：

| 写入的文件名 | 下载地址（`MetaCubeX/meta-rules-dat` 的 `latest` 发行） | 数据目录里已有这些文件之一就跳过 |
| --- | --- | --- |
| `geoip.metadb` | `geoip.metadb` | `geoip.metadb`、`Country.mmdb`、`geoip.db` |
| `GeoSite.dat` | `geosite.dat` | `GeoSite.dat` |

文件名和下载地址与内核的默认值相同（`reference/mihomo/constant_path.go` 和 `config_config.go` 的 `GeoXUrl`），内核按不区分大小写的文件名在数据目录里查找，`geodata::existing` 用同样的规则。这样内核启动时看到文件已经存在，不会再自己下载。`ASN.mmdb` 和 `GeoIP.dat` 只有用到相应规则时才需要，仍由内核在用到时下载。

下载的内容先写到同目录的临时文件再 `rename`，中断不会留下半个文件。小于 1 KB 的响应当作错误页面拒绝，上限是 128 MB。覆盖已有文件时沿用它原来的名字，避免目录里出现两个内核都认的文件。界面里的“更新 GeoData”没有变，仍是调内核的接口。

### 8.10 程序升级（`feat/app_upgrade.rs`、`src/cli.rs`）

程序用 `axoupdater` 0.10.3 作为库检查并升级自身，不需要单独的更新器可执行文件。`dist-workspace.toml` 里 `install-updater = false`，发布包中只有 `clash-verge-cli` 一个程序。cargo-dist 生成的安装脚本在安装时已经写出安装凭据，axoupdater 直接读取它。

`check()` 只检查版本，`upgrade(quiet_installer)` 检查并在有新版本时安装，两者共用 `prepare()`：

1. `AxoUpdater::new_for("clash-verge-cli")`，再调 `load_receipt()`。凭据位置是 `$XDG_CONFIG_HOME/clash-verge-cli/clash-verge-cli-receipt.json`，没有设置 `XDG_CONFIG_HOME` 时是 `$HOME/.config/clash-verge-cli/clash-verge-cli-receipt.json`。凭据记录发行来源（GitHub 的 `H2CO3Bearcard/clash-verge-tui`）、版本、安装目录和是否修改 PATH。
2. 没有凭据（例如手动解压 `.tar.xz`）时，`configure_without_receipt()` 把当前可执行文件所在目录当作安装目录，把发行来源设为同一仓库，应用名设为 `clash-verge-cli`。
3. 当前版本以编译时的 `CARGO_PKG_VERSION` 为准，覆盖凭据里的版本。`build_client()` 用 rustls 建 reqwest 客户端，代理来自 `network::environment_proxy()`：设置了代理就只经代理，否则调用 `no_proxy()`。连接超时 20 秒，请求总超时 120 秒。
4. `check_receipt_is_for_this_executable()` 核对当前可执行文件目录与凭据里的安装目录。对不上就报错退出，防止用凭据把另一处安装的二进制覆盖掉。
5. 检查时，`query_new_version()` 查询最新版本，`is_update_needed()` 比较当前版本；升级时 `run()` 重新检查，确实有新版本才下载发行页里的 `clash-verge-cli-installer.sh`。
6. axoupdater 执行安装脚本，并通过 `CARGO_DIST_FORCE_INSTALL_DIR` 和 `CLASH_VERGE_CLI_INSTALL_DIR` 把安装目录设为第 4 步确认的目录。脚本下载对应架构的 `.tar.xz`，用固定哈希校验后替换二进制，并更新安装凭据。在命令行里安装器输出直接显示；在界面里 `quiet_installer` 为真，关闭安装器输出，避免破坏备用屏幕，失败时安装器的输出仍会收进错误信息。

代理环境变量的顺序是 `https_proxy`、`HTTPS_PROXY`、`all_proxy`、`ALL_PROXY`、`http_proxy`、`HTTP_PROXY`，取第一个非空值，缺少协议时补 `http://`。和 `init` 一样，设置了代理就只经代理，失败不会回退到直连。安装脚本继承同样的环境变量，所以它内部下载发行包也走代理。

GitHub 的未认证 API 对每个出口 IP 限制每小时 60 次，经共享代理时很容易用完额度并返回 403。`prepare()` 按 `GH_TOKEN`、`GITHUB_TOKEN` 的顺序取第一个非空环境变量，传给 `AxoUpdater::set_github_token`；认证后限额提高到每小时 5000 次，令牌只用于查询 GitHub API，不会出现在日志和错误信息里。遇到 403 时，`failure()` 在错误链里附上说明，提示更换代理节点、去掉代理直连、等待额度重置或设置令牌。

命令行 `clash-verge-cli upgrade --check` 只打印当前是否最新或可用的新版本，`clash-verge-cli upgrade` 执行升级；失败时退出码为 1。两者都不需要拿数据目录的单实例锁，因为不改数据目录。升级后进程仍运行旧版本，用户重新启动 `clash-verge-cli` 后生效，后台运行的内核不受影响。界面里对应“设置 → Verge 高级设置 → 升级程序”，触发 `Action::UpgradeApp`，在后台任务里调 `upgrade(true)`，结果通过状态栏提示显示。

## 9. 终端界面（`src/tui`）

### 9.1 文件一览

| 文件 | 行数 | 作用 |
| --- | --- | --- |
| `mod.rs` | 294 | `run()`、事件循环、切页清屏、宽字符尾格修正、挂起和恢复终端 |
| `app.rs` | 950 | `App`：界面状态、按键路由、整体布局 |
| `actions.rs` | 829 | `Action` 和 `AppEvent`，在后台任务里执行操作 |
| `streams.rs` | 560 | `Live`：四路 WebSocket 实时数据 |
| `data.rs` | 495 | 读取内核数据并转成界面用的结构 |
| `forms.rs` | 1,073 | 构造表单，把表单内容转成 `Action` |
| `modal.rs` | 805 | 弹窗：确认框、选择列表、表单、信息框、长文本、二维码 |
| `external.rs` | 206 | 用外部编辑器修改订阅文件 |
| `qr.rs` | 196 | 分享链接和二维码的点阵 |
| `pages/` | 3,011 | 七个页面和它们共用的工具 |
| `widgets.rs`、`scroll.rs`、`input.rs`、`text.rs`、`theme.rs`、`delay.rs`、`notice.rs` | 约 900 | 卡片和表格、列表滚动、文本输入、按显示宽度处理文本、颜色、延迟的分级、通知文案 |

### 9.2 启动和退出

`src/main.rs` 用 `cli::Command::parse` 解析参数。参数不认识时打印用法并以 2 退出。`--help` 和 `--version` 直接输出。`init` 走第 8.9 节，`update` 走第 8.8 节，`upgrade` 走第 8.10 节。没有参数时启动界面：先用 `cli::lock_for_tui()` 拿单实例锁（第 5.3 节），这一步在动任何文件之前；再建一个 tokio 多线程运行时，`block_on(tui::run())`。锁一直持有到进程结束。

`run()` 的顺序：

1. `utils::logger::init()` 打开程序日志。
2. `utils::init::init_config()` 建目录，写出缺少的默认配置文件。
3. `Config::init_config_before_window()` 加载四份配置，确保订阅索引里有默认的 Merge 和 Script 项。
4. `notify::take_receiver()` 取走后端通知的接收端。
5. `Live::new` 和 `streams::spawn` 启动四个实时数据任务。
6. 建 `App`，派发 `Action::Startup` 和 `Action::LoadCoreVersions`。
7. `ratatui::try_init()` 进入备用屏幕和 raw 模式，开启 bracketed paste。
8. 进入事件循环。
9. 循环结束后恢复终端，`Handle::global().set_is_exiting()`。
10. 内核在运行时，按 `app.quit` 决定：`Quit::StopCore` 就停止内核，否则打印一行提示说明内核仍在后台运行。

第 6 步在第 7 步之前，所以界面出现时内核已经在启动中。`Action::Startup` 在后台任务里执行：内核已安装才做 `Config::init_runtime_config()`（校验要运行内核），然后 `CoreManager::global().init()` 接管或启动内核，最后 `feat::timer::start()`。内核文件不存在时，这个任务发一个 `AppEvent::Ask`，界面弹出“下载内核”的确认框。

### 9.3 事件循环

```mermaid
flowchart LR
    K["键盘和粘贴：crossterm EventStream"] --> L
    B["后端通知：BackendEvent"] --> L
    A["后台操作的结果：AppEvent"] --> L
    T["250ms 定时器"] --> L
    S["SIGTERM、SIGHUP"] --> L
    L["tokio::select!"] --> U["更新 App 状态"]
    U --> Y["app.sync() 重读配置和内核状态"]
    Y --> D["terminal.draw"]
    D --> L
```

循环每一轮先决定是否重绘，再等待下一个事件：

- 键盘、后端通知、后台结果到来时，处理完就重绘。
- 定时器到来时调用 `app.on_tick()`，由它返回是否需要重绘。条件是实时数据有更新（`live.take_dirty()`）、有操作在进行（转动状态行的进度标记）、通知到期，或者每 4 个 tick 固定重绘一次（刷新运行时长等）。
- 收到 `SIGTERM` 或 `SIGHUP` 时循环直接返回。此时 `app.quit` 是 `None`，所以内核保持运行。

定时器的 `MissedTickBehavior` 设成 `Skip`。界面忙的时候错过的 tick 不会补发。

切换页面时 `App::set_page()` 记下整屏重绘标志。下一次绘制前，事件循环调用 `clear_for_redraw()`：让后端清屏，再调用 `Terminal::swap_buffers()` 丢弃上一帧。这样画到新页面的所有非空单元格都会重新输出，不依赖终端把上一页的宽字符覆盖干净。ratatui 默认只输出两个缓冲区之间的差异，只做差量刷新时，部分终端会在上一页的宽字符附近留下残影。`clear_for_redraw()` 也不调用 `Terminal::clear()`，后者要查询终端光标位置，终端不回答时会等到超时。

每一帧渲染到缓冲区之后，`WideCells::prepare()` 记下这一帧宽字符占用的列。下一帧同一位置变窄或被清空时，它把宽字符占过的尾格标成 `AlwaysUpdate`，强制重新输出尾格内容。这样不用切页，列表变短或内容变化时也不会留下后半个字符。例如旗标 emoji 在部分终端里显示成两列独立字母，ratatui 把它当成一个两列宽字符，差量刷新只改写首列，尾列就会残留第二个字母。

每一轮开头还会检查 `app.take_edit_request()`。有待处理的编辑请求时，循环挂起界面、运行外部编辑器、恢复界面，然后才继续，见第 9.12 节。

除了等外部编辑器之外，循环本身不做任何耗时的事。`app.sync()` 只读几个 `Arc` 快照和原子变量。网络请求、文件读写、内核的启停都在别的任务里。这保证了按键始终有响应。

### 9.4 `App` 和 `Ctx`

`App` 持有界面的全部状态：

| 字段 | 含义 |
| --- | --- |
| `tx` | `AppEvent` 的发送端，交给后台任务 |
| `quit` | `Option<Quit>`，`KeepCore` 或 `StopCore`。不是 `None` 时循环结束 |
| `ctx` | `Ctx`，各页面共用的只读数据 |
| `page`、`pages` | 当前页面，以及七个页面各自的状态 |
| `modal` | 当前的弹窗 |
| `asks` | 排队的确认框。当前弹窗关闭后依次弹出 |
| `form_busy` | 表单提交的操作还没有结果 |
| `edit_request` | 等事件循环去打开的外部编辑器 |
| `notice`、`history` | 状态行里的当前通知，以及最近 100 条通知 |
| `pending` | 正在进行的操作，每项是 `(id, 说明)` |
| `startup_id` | 启动操作的 id。它还在时侧栏显示“启动中” |
| `loading` | 代理、规则、版本三种数据是否正在加载，用来去重 |
| `refresh_wanted` | 下一个 tick 重新加载内核数据 |
| `ticks` | tick 计数 |

`Ctx` 是页面渲染和处理按键时能看到的全部数据：

| 字段 | 来源 |
| --- | --- |
| `clash`、`verge`、`profiles` | 三份配置的已提交快照（`data_arc()`），每次绘制前由 `sync()` 重读 |
| `running`、`uptime`、`core_failure` | `CoreManager` |
| `proxies`、`rules`、`version` | 内核 API，由 `LoadProxies`、`LoadRules`、`LoadVersion` 加载 |
| `core_versions` | 已安装的正式版和预览版内核的版本 |
| `delays` | 本次运行里测出的延迟，键是（代理组，节点） |
| `live` | `Arc<Live>`，实时数据 |

配置快照是 `Arc`，重读只是克隆一个指针。配置在后台被修改并提交后，下一次绘制就能看到新值，不需要额外的通知。

`sync()` 还负责发现内核状态的变化。内核从未运行变为运行时，派发三个加载操作并刷新 IP 信息。变为停止时，清空 `proxies`、`rules`、`version`、`delays`，以及实时数据里的速度、内存和连接列表。已收到的日志保留。

### 9.5 一次操作的生命周期

页面不直接调用后端。它处理按键后往 `Out` 里放命令，由 `App` 执行。只有日志页的暂停和清除例外，它们直接改 `Live` 里的界面状态，不涉及后端。

```mermaid
sequenceDiagram
    participant P as 页面
    participant A as App
    participant T as 后台任务
    participant B as 后端 feat、core
    P->>A: Out 里的 Run(Action)
    A->>A: 去重，分配 id，记入 pending
    A->>T: actions 的 spawn（id、action、form、tx）
    T->>B: 调用 feat 或内核 API
    B-->>A: BackendEvent（通知、刷新），经 core 的 notify 通道
    T-->>A: AppEvent（中间数据，例如 NodeDelay）
    T-->>A: AppEvent 的 Finished（id、form、outcome）
    A->>A: 清 pending，显示结果，置 refresh_wanted
```

各部分的职责：

- **`Cmd`** 有三种：`Run(Action)` 执行操作，`Open(Modal)` 打开弹窗，`Notify(Level, String)` 显示通知。
- **`Action`** 是一个枚举，有 41 个变体，覆盖界面能发起的所有操作，例如 `SwitchProfile(uid)`、`SelectNode { group, proxy, unfix }`、`PatchClash(Mapping)`、`SavePorts(settings)`、`UpgradeCore`、`UpgradeApp`。`Action::label()` 返回执行期间显示在状态行里的说明。后台的数据刷新（`LoadProxies` 等）返回 `None`，不显示。
- **`App::spawn`** 做四件事。`Action::EditFile` 不进后台任务，记进 `edit_request` 等事件循环处理，因为编辑器要独占终端。`LoadProxies`、`LoadRules`、`LoadVersion` 已在加载时直接忽略。带说明的操作如果已有同样说明的在进行，显示“……，请稍候”并忽略。其余情况分配 id，记入 `pending`，调用 `actions::spawn`。
- **`actions::spawn`** 启动一个 tokio 任务执行 `run(action, &tx)`，结束时发 `AppEvent::Finished`。结果的类型是 `Outcome = Result<Option<String>, String>`：成功时可以带一句提示，失败时是要显示的错误。
- **`AppEvent`** 的其他变体用来在操作进行中送回数据：`Proxies`、`Rules`、`Version`、`CoreVersions`、`IpInfo`、`SiteDelay`、`NodeDelay`、`Notice`、`Ask`、`Text`。`Text` 带回一段要用只读弹窗显示的长文本，“打开文件”和“当前配置”用它。例如延迟测试以 10 个并发执行，每测完一个节点发一个 `NodeDelay`，界面逐个更新。
- **`App::on_finished`** 把 id 从 `pending` 里去掉。带说明的操作完成后置 `refresh_wanted`，下一个 tick 重新加载代理、规则和版本。由表单发起的操作，成功则关闭表单，失败则把错误的第一行写进表单的 `error`，表单保持打开让用户修改。

`actions.rs` 里的错误消息都经过 `help::mask_err`，订阅链接里的令牌不会出现在界面上。

### 9.6 实时数据（`streams.rs`）

流量、内存、连接、日志这四类数据由内核通过 WebSocket 持续推送。它们不走 `AppEvent`，因为频率高，逐条发事件会让事件循环不停重绘。

`Live` 是一个共享对象：

- `data: Mutex<LiveData>`：当前上下行速度、速度历史（各 240 个点）、内存、累计流量、连接列表、日志（最多 2000 条）、`logs_total`。
- `dirty`：有新数据时置位。`on_tick` 用 `take_dirty()` 读取并清除，决定是否重绘。
- 日志等级和暂停标记。

`streams::spawn` 启动四个常驻任务，每个维护一路 WebSocket：

1. 程序正在退出就结束。
2. 内核没在运行就等 500ms 再看。
3. 连接，把回调交给 `mihomo-api`。回调把收到的 JSON 解析后写进 `LiveData` 并置 `dirty`。
4. 回调里持有一个 mpsc 发送端。连接结束时 `mihomo-api` 丢弃回调，发送端随之丢弃，任务这边的接收端返回 `None`，任务就知道连接断了。
5. 等 1 秒后重连。

几个处理细节：

- **连接速度**。内核推送的是每条连接的累计流量。`on_connections` 用这次和上次快照的差值算出每条连接的速度。
- **日志等级**。换等级时通知日志任务断开并用新等级重连。已经收到的日志在显示时用 `LogFilter::admits` 再按等级筛一遍。
- **日志序号**。`logs_total` 是累计收到的条数。日志页用它在旧日志被挤掉后仍然停在同一条上。
- **暂停**。暂停时新日志直接丢弃。

界面渲染时短暂地锁住 `data` 读取。写入方只在收到消息时持锁，两边持锁的时间都很短。

### 9.7 数据什么时候刷新

| 数据 | 刷新时机 |
| --- | --- |
| 配置快照 | 每次绘制前 |
| 内核是否运行、运行时长 | 每次绘制前 |
| 流量、内存、连接、日志 | 内核推送 |
| 代理 | 内核启动后；切到首页或代理页时；停在这两页时每 8 个 tick（2 秒）；操作完成后；收到 `Refresh::{Clash, Profiles, Proxies}` 后 |
| 规则 | 内核启动后；切到规则页时；操作完成后；收到上述 `Refresh` 后 |
| 已安装的内核版本 | 启动时；切到设置页时；安装或升级后 |
| IP 信息 | 内核启动后；每 1200 个 tick（5 分钟）；首页手动刷新 |

`Refresh::Verge` 不触发加载，因为本程序的设置不影响内核里的代理和规则，下次绘制读到的配置快照已经是新的。

IP 信息由 `data::fetch_ip_info` 获取。它从 6 个 IP 查询服务里随机选一个开始，失败就试下一个。内核在运行时请求经过混合端口，显示的是代理出口的 IP。

### 9.8 页面（`pages/`）

`Pages` 持有七个页面的状态，按当前的 `Page` 分发五个方法。另有 `profile_menu_selected`，把订阅操作菜单里选中的项交回订阅页：

| 方法 | 作用 |
| --- | --- |
| `render(page, frame, area, ctx)` | 绘制 |
| `key(page, key, ctx, out)` | 处理按键，把要做的事放进 `out` |
| `hints(page, ctx)` | 返回底部提示行要显示的按键 |
| `capturing(page)` | 页面的过滤框是否正在输入。为真时全局快捷键让路 |
| `paste(page, pasted)` | 把粘贴的文本交给过滤框 |

| 页面 | 文件 | 内容 |
| --- | --- | --- |
| 首页 | `home.rs` | 八张卡片：当前订阅、当前节点、代理模式、网站测试、流量统计、IP 信息、Clash 信息、系统信息。宽度不小于 84 列时排成两列 |
| 代理 | `proxies.rs` | 左边代理组，右边节点。选择节点、延迟测试、排序、过滤、代理集合 |
| 订阅 | `profiles.rs` | 订阅表格和详情。导入、切换、更新、编辑信息、删除，以及操作菜单和全局扩展菜单 |
| 连接 | `connections.rs` | 实时连接表格。排序、过滤、详情、关闭。宽度小于 110 列时只显示 5 列 |
| 规则 | `rules.rs` | 规则表格和规则集合 |
| 日志 | `logs.rs` | 内核日志。等级、暂停、清除、过滤 |
| 设置 | `settings.rs` | “Clash 设置”“Clash 内核”“Verge 高级设置”三组，共 16 行 |

`pages/mod.rs` 里有几个页面共用的函数：`table`（带表头和滚动的表格）、`mode_select`（代理模式的选择列表）、`delay_test`（根据代理组和成员构造 `Action::TestDelays`）、`padded`、`split_top`、`split_bottom`。

**订阅的操作菜单**。`m` 打开选中订阅的菜单，`o` 打开全局扩展菜单。菜单项是 `MenuEntry`，顺序和文案与上游订阅卡片的右键菜单相同：远程订阅 13 项，本地订阅 10 项（没有分享二维码和两种更新），全局扩展 2 项。

菜单是一个 `Select` 弹窗，它的 `SelectKind::Profile(ProfileMenu)` 带着订阅的 uid 和各选项对应的 `MenuEntry`。选中后 `App::on_select` 调 `Pages::profile_menu_selected`，订阅页按 uid 重新查找订阅再执行。按 uid 查找是因为菜单打开期间订阅可能已被后台更新或删除，按列表位置会选错。`Enter`、`u`、`e`、`x` 这几个快捷键和菜单走同一个 `run_entry`。

| 菜单项 | 做法 |
| --- | --- |
| 使用、编辑信息、更新、删除 | 原有的 `Action` |
| 分享二维码 | 打开 `Modal::Qr`，见第 9.9 节 |
| 编辑文件 | `Action::EditFile`，uid 是订阅本身 |
| 编辑规则、编辑节点、编辑代理组、扩展覆写配置、扩展脚本 | `Action::EditFile`，uid 取自 `item.current_rules()` 等。订阅没有对应文件时给出提示 |
| 全局扩展覆写配置、全局扩展脚本 | `Action::EditFile`，uid 是 `Merge`、`Script` |
| 打开文件 | `Action::ViewProfileFile`，读出内容后经 `AppEvent::Text` 用只读弹窗显示，标题里带文件路径 |
| 更新（代理） | `Action::UpdateProfileViaProxy` |

上游的“更新”把 `with_proxy` 和 `self_proxy` 都设为 false，“更新（代理）”走系统代理。终端版不接管系统代理，所以“更新（代理）”在环境变量里配了代理时用它（`with_proxy`），否则经本机内核的代理端口下载（`self_proxy`）。这两个选项经 `feat::profile::update_profile_with` 只在这一次更新里盖过订阅自己的设置。

上游用内置的 Monaco 编辑器改文件，规则、节点、代理组另有可视化编辑器。终端版都交给外部编辑器，直接编辑同一份 YAML。

代理页的数据来自 `data.rs`。它把 `ProxyViewV1` 转成 `Proxies`、`Group`、`Member`。每个 `Member` 带一个 `Target`，决定延迟测试调哪个接口：

| `Target` | 含义 | 接口 |
| --- | --- | --- |
| `Group`、`Core` | 代理组，或写在配置里的节点 | `delay_proxy_by_name` |
| `Provider(name)` | 来自代理集合的节点 | `healthcheck_node_in_provider` |
| `Unresolved` | 内核里找不到 | 不测试 |

### 9.9 弹窗和表单（`modal.rs`、`forms.rs`）

`Modal` 有六种：

| 变体 | 用途 | 关闭时 |
| --- | --- | --- |
| `Confirm` | 确认框，带一个待执行的 `Action` | 选“是”就派发这个 `Action` |
| `Select` | 选择列表，带一个 `SelectKind` | `App::on_select` 按 `SelectKind` 处理选中的项 |
| `Form` | 表单，带一个 `FormKind` | `forms::submit` 把内容转成 `Action` |
| `Info` | 可滚动的文本，自动折行，用于帮助、通知历史、连接详情、单条日志的全文 | 无 |
| `Text` | `TextView`：只读的长文本，不折行，可以上下左右滚动，占满页面区域。用于“打开文件”和“当前配置” | 无 |
| `Qr` | 二维码 | 无 |

`SelectKind` 有 `Mode`、`AppLogLevel`、`ClashLogLevel`、`Core`、`Quit`、`HomeGroup`、`HomeNode`、`Profile(ProfileMenu)`。`FormKind` 有 `Import`、`EditProfile`、`Ports`、`Controller`、`Dns`、`Tunnel`、`Lan`。

**配置文件不折行**。YAML 的缩进有含义，折行后看不出层级，所以 `TextView` 按列裁剪并支持左右滚动。标题栏右侧显示当前可见的行号范围。

**二维码**（`qr.rs`）。内容与上游的 `qr-viewer` 相同：订阅链接加上 `name=<名称>`，名称按 `encodeURIComponent` 的规则编码，容错等级 M。`qrcode` crate 只负责算出点阵，绘制是自己做的：一个字符格用 `▀`、`▄`、`█`、空格画上下两个点，这样点在终端里接近正方形。颜色固定为白底黑字，不跟随终端主题，否则深色主题下扫不出来。

`Qr` 保存同一段内容在容错等级 M 和 L 下的两个点阵。`fit(columns, rows)` 按“留白 4 格的 M、留白 4 格的 L、留白 2 格的 M、留白 2 格的 L”的顺序找第一个放得下的画法。都放不下时弹窗改为提示需要的终端大小。订阅链接里有令牌，弹窗里不另外显示明文链接。

**局域网表单**。`forms::lan` 从 `LanSettings::read(ctx.clash_config(), &ctx.verge)` 回填。“监听地址”是一组 `Check`：第一项是“全部地址”，后面每个可选的地址一项。可选的地址来自 `netif::interfaces()`，加上已经选中但本机现在没有的地址（标为“不在本机”，不会被悄悄丢掉，用户可以自己取消）。各项对应的 `IpAddr` 存在 `FormKind::Lan { addresses }` 里，提交时与 `Form::check_values("listen")` 按下标配对。表单只编辑第一个账号，其余账号和手写的免验证网段原样保留。提交时逐段解析 IP 段，调 `LanSettings::validate()`，与当前设置相同就直接关闭，否则派发 `Action::SaveLan`。

表单的字段是 `FieldValue`：`Text`（文本输入）、`Toggle`（开关）、`Check`（多选里的一项）、`Choice`（几个选项里选一个）、`Section`（分组标题，不能获得焦点）。

`Check` 按字段的 `id` 分组。组里可以有一项 `catch_all`，表示“全部”。`Form::flip_check` 保持它和其他项互斥：选中任何一项具体的，“全部”自动取消；具体的项都取消后，“全部”自动选中；选中“全部”会清掉其他项；“全部”不能直接取消。这样表单里不会出现一项都没选的状态。

`forms::submit(form, ctx)` 返回 `Result<Option<Action>, String>`：

- `Err(message)`：输入不合法。消息显示在表单里，不发起操作。
- `Ok(None)`：没有改动，直接关闭表单。
- `Ok(Some(action))`：以 `form = true` 派发。`form_busy` 置位，结果回来之前不能重复提交。

表单的校验分两层。能立刻判断的检查（端口范围、地址格式、隧道的监听地址能否绑定）在 `forms.rs` 里做，马上给出提示。需要后端才能判断的（代理端口被占用、内核拒绝配置）由操作的结果带回来，同样显示在表单里。

确认框可以排队。后台任务发来 `AppEvent::Ask` 时如果已有弹窗，确认框进入 `asks`，等当前弹窗关闭后弹出。

### 9.10 按键路由和布局

`App::on_key` 的顺序：

1. 有弹窗时，按键全部交给 `modal_key`。
2. `Ctrl+C` 等同于退出。
3. 页面的过滤框不在输入状态时，处理全局键：`q` 退出，`n` 通知历史，`?` 帮助，`1` 到 `7` 切换页面，`Tab` 和 `Shift+Tab` 切换到下一页和上一页。
4. 其余按键交给当前页面。

退出时如果内核在运行，弹出一个选择列表：让内核继续运行、同时停止内核、取消。内核没在运行就直接退出。

布局由 `App::render` 决定：

```text
宽度 ≥ 76 列                          宽度 < 76 列
┌──────────┬─────────────────────┐    ┌──────────────────────────────┐
│ 侧栏     │                     │    │ 页签（一行）                  │
│ 16 列    │ 页面                │    ├──────────────────────────────┤
│ 页面列表 │                     │    │ 页面                         │
│ 内核状态 │                     │    │                              │
│ 模式速度 │                     │    │                              │
├──────────┴─────────────────────┤    ├──────────────────────────────┤
│ 状态行：进行中的操作或通知      │    │ 状态行                       │
│ 提示行：当前可用的按键          │    │ 提示行                       │
└────────────────────────────────┘    └──────────────────────────────┘
```

- 终端小于 40×8 时只显示“终端窗口太小”。
- 状态行优先显示正在进行的操作（带转动的标记），其次是当前通知。通知太长时截断并提示按 `n` 看全文。
- 提示行放不下时，从后往前去掉页面自己的提示，保留 `n`、`?`、`q`。完整的按键列表在 `?` 帮助里。
- 弹窗画在页面区域之上，不遮挡状态行和提示行。`widgets::popup` 清空弹窗区域时，会把紧挨着左边框的宽字符换成空格，否则它的右半边会盖住边框。

所有文本的宽度都用 `unicode-width` 计算（`text.rs`）。中文字符占两列，截断和对齐都按显示宽度计算。

### 9.11 通知（`notice.rs`）

通知有两个来源：

- 后台操作的结果（`Outcome`）和 `AppEvent::Notice`，文案在 `actions.rs` 里直接写成中文。
- 后端的 `BackendEvent::Notice`。`notice::backend_text(status, message)` 把 `NoticeStatus` 翻译成中文和等级。内核的报错是整段日志，`notice::clean_core_error` 只留下其中 `level=error` 那几行的 `msg` 内容。

通知显示在状态行，按等级停留 4 秒（信息、成功）、8 秒（警告）或 12 秒（错误）。全部通知进入 `history`，按 `n` 查看。

### 9.12 外部编辑器（`external.rs`、`mod.rs`）

编辑订阅文件是界面里唯一需要把终端让出去的操作。

```mermaid
sequenceDiagram
    participant P as 订阅页
    participant A as App
    participant L as 事件循环
    participant E as 编辑器
    participant B as feat 的 profile_file
    P->>A: Run(Action 的 EditFile)
    A->>A: 记入 edit_request，不进后台任务
    L->>A: take_edit_request()
    L->>B: locate、read
    L->>L: 写出 edit/ 下的工作副本
    L->>L: 丢弃 EventStream，恢复终端
    L->>E: sh -c '编辑器 "$1"' sh 工作副本
    E-->>L: 退出
    L->>L: 读回并删除工作副本，重新接管终端，新建 EventStream
    L->>A: on_edited(Changed、Unchanged 或 Failed)
    A->>B: 内容有变化时 Action 的 SaveProfileFile，走第 8.6 节的 save
```

几个细节：

- **编辑器的选择**。`$VISUAL`、`$EDITOR`，然后是 `PATH` 里第一个存在的 `sensible-editor`、`editor`、`vim`、`vi`、`nano`。环境变量的值可以带参数（如 `code -w`），所以交给 `sh -c` 解析。文件路径作为位置参数 `$1` 传入，不拼进命令字符串。
- **工作副本**。编辑的是 `<数据目录>/edit/<文件名>`，不是订阅目录里的文件。这样编辑器的自动保存、交换文件、没写完的内容都碰不到内核正在使用的文件。编辑器退出后内容与交给它时相同就什么都不做。
- **挂起**。先丢弃 `EventStream`。它有一个后台线程在读终端，不停掉会和编辑器抢输入。然后关闭 bracketed paste，`ratatui::restore()` 退出备用屏幕和 raw 模式。
- **信号**。终端离开 raw 模式后，`Ctrl+C` 会把 `SIGINT` 发给整个前台进程组，包括界面进程。编辑器运行期间 `IgnoredSignals` 让界面进程忽略 `SIGINT` 和 `SIGQUIT`，结束后恢复。这与 git 调用编辑器时的做法相同。
- **恢复**（`resume`）。重新进入 raw 模式和备用屏幕，清屏，换一个新的 `Terminal`，下一次绘制就是完整的重绘。不调 `ratatui::try_init()`，它会再装一次 panic 钩子。也不调 `Terminal::clear()`，它要向终端查询光标位置，终端不回答时会等 2 秒后报错。
- **保存失败**。`save_profile_file` 发一个 `AppEvent::Ask`：“继续编辑”会带着改过的内容（`EditRequest::draft`）重新打开编辑器，“放弃修改”则丢弃。文件在这期间一直是原内容。
- 编辑器运行期间事件循环不处理其他事件。后台任务（实时数据、定时更新、正在进行的操作）照常运行，结果留在通道里，界面恢复后一次处理。

## 10. 典型流程

下面用三个例子把前面各层串起来。

### 10.1 启动

1. `main` 拿到数据目录的单实例锁。`run()` 初始化日志和配置文件，加载四份配置。
2. 实时数据任务启动。此时内核没在运行，它们每 500ms 检查一次。
3. `Action::Startup` 在后台开始执行。界面出现，侧栏显示“启动中”。
4. `Config::init_runtime_config()` 生成 `clash-verge.yaml` 并校验。
5. `CoreManager::init()`：数据目录的套接字上已有内核就接管，否则启动一个。
6. 内核就绪，`restore_selected_nodes()` 恢复已选节点。
7. `Startup` 结束，`AppEvent::Finished` 到达。
8. 下一次 `sync()` 发现 `running` 变为真，派发 `LoadProxies`、`LoadRules`、`LoadVersion`、`FetchIp`。
9. 实时数据任务连上 WebSocket，首页开始显示流量。

### 10.2 切换订阅

1. 用户在订阅页选中一项按 Enter。`profiles.rs` 往 `Out` 里放 `Cmd::Run(Action::SwitchProfile(uid))`。
2. `App::spawn` 记下 `(id, "正在切换订阅")`，状态行显示进度。
3. 后台任务调用 `feat::profile::switch_profile(uid)`。
4. profiles 草稿里的当前订阅改为目标。`update_config_forced()` 生成候选配置，内核校验。
5. 校验通过：`clash-verge.yaml` 被改写，内核重载。草稿提交，`profiles.yaml` 保存，开始恢复这个订阅的已选节点。后端发 `Refresh::Clash` 和 `Refresh::Profiles`。
6. 校验不通过：草稿丢弃，后端发一条校验失败的通知。内核和文件都没变。
7. `AppEvent::Finished` 到达，状态行显示结果。
8. 下一次绘制时 `sync()` 读到新的 profiles 快照，订阅页的当前标记移到新订阅。下一个 tick 重新加载代理和规则。

### 10.3 修改混合端口

1. 用户在设置页打开端口表单，改了混合端口，提交。
2. `forms::submit` 检查格式，返回 `Action::SavePorts(settings)`。`form_busy` 置位。
3. 后台任务调用 `feat::ports::save_proxy_ports`：生成候选配置，探测端口，内核校验，写文件，重启内核，保存 `config.yaml` 和 `verge.yaml`。
4. 端口被占用：返回 `Conflict { port }`。表单保持打开，显示“端口 N 已被占用”。草稿和文件都已回滚。
5. 成功：表单关闭，状态行显示“端口设置已保存”。
6. 内核重启期间，`sync()` 先后看到 `running` 变假再变真，清空并重新加载内核数据。实时数据任务断开后自动重连。

## 11. 并发模型

进程里长期存在的任务：

| 任务 | 位置 | 数量 |
| --- | --- | --- |
| 事件循环 | `tui/mod.rs` | 1，在主任务上 |
| 实时数据 | `tui/streams.rs` | 4 |
| 订阅自动更新 | `feat/timer.rs` | 1 |
| 已选节点的恢复 | `config/profiles.rs` | 1，第一次请求时启动 |
| DNS 覆写状态的同步 | `config/dns.rs` | 1，按需启动 |
| 内核进程的退出监视 | `core/manager/lifecycle.rs` | 每个内核进程 1 个 |

此外每个 `Action` 在执行期间占一个任务。阻塞的工作（序列化大的 YAML、解压内核、探测端口）放进 `spawn_blocking`。

任务之间的通信方式：

| 方向 | 方式 |
| --- | --- |
| 后台操作 → 界面 | `AppEvent`，无界 mpsc |
| 后端 → 界面 | `BackendEvent`，无界 mpsc（`core::notify`） |
| 实时数据 → 界面 | `Live` 里的 `Mutex<LiveData>` 加 `dirty` 标记 |
| 界面 → 后端 | 直接调用 `feat` 的函数（在后台任务里） |
| 配置的读取 | `Draft::data_arc()` 返回的 `Arc` 快照，不加锁读 |
| 请求恢复已选节点 | `watch` 通道，带 generation |
| 唤醒自动更新任务 | `tokio::sync::Notify` |

界面状态（`App`）只在事件循环里被修改，不需要锁。后端状态的并发由第 6.4 节的四把锁和 `Draft` 的事务控制。

## 12. 日志

终端被界面占用，所以日志只写文件。

| 文件 | 内容 | 大小控制 |
| --- | --- | --- |
| `logs/latest.log` | 本程序的日志 | 启动时超过 4 MB 就从头写 |
| `logs/core.log` | 内核的标准输出和标准错误 | 每次启动内核时清空；运行中超过 8 MB 时清空 |

程序日志的等级由环境变量 `CLASH_VERGE_CLI_LOG` 设置，默认 `info`。只有 target 是 `app` 或以 `clash_verge_cli` 开头的日志跟随这个等级。依赖库的日志只记录 `warn` 及以上，否则调试等级下它们的输出量太大。

移植来的代码用 `logging!(level, Type::Core, "...")` 宏，`Type` 是日志的分类。新写的界面代码用 `log::debug!(target: "app", ...)`。

界面的日志页显示的是内核经 WebSocket 推送的日志，与这两个文件无关。日志页的等级和设置页里内核的日志等级是两个独立的设置：前者决定订阅 WebSocket 时请求的等级，后者写进内核配置的 `log-level`，影响 `core.log`。

## 13. 错误处理和敏感信息

**错误的传递**。后端函数返回 `anyhow::Result`。`actions.rs` 把错误连同上下文格式化成一行中文前缀加原因，例如“启动内核失败: ……”，作为 `Outcome` 的 `Err` 发给界面。配置校验的结果用 `ValidationOutcome` 表示，不通过不算 `Err`，调用方按结果决定回滚还是提交。

**需要用户决定的错误**。内核文件不存在时返回 `CoreMissing`。`actions.rs` 用 `downcast_ref` 识别它，改为弹出“下载内核”的确认框，不显示成错误。

**内核为什么没在运行**。`CoreManager::startup_error` 保留上一次启动失败或意外退出的原因，附带 `core.log` 的最后 12 行。设置页在内核的开关旁显示它，直到内核再次启动成功。

**订阅链接**。订阅链接通常带有令牌。`help::mask_url` 和 `help::mask_err` 在写日志和显示到界面之前遮掩它。`profiles.yaml` 里保存的是完整链接。

**文件权限**。内核以 `umask 077` 启动，控制套接字和内核创建的文件只有当前用户能访问。控制套接字没有另外的鉴权，文件权限就是它的访问控制。

## 14. 与上游的对应关系

| 上游（Clash Verge Rev） | 本项目 |
| --- | --- |
| React 前端和 Tauri 命令（`cmd/`） | `src/tui`。界面在同一个进程里直接调用 `feat` |
| Tauri 事件 | `core::notify` 的进程内通道 |
| `Handle` 包着 `AppHandle` | 精简的 `Handle`：内核客户端、退出标记、通知出口 |
| Tauri 的异步运行时 | tokio |
| tauri-plugin-mihomo | `crates/mihomo-api` |
| 内核以服务模式或 sidecar 运行 | 只有 sidecar。`setsid` 让内核独立于终端，下次启动时接管 |
| 内核放在应用可执行文件旁边，随安装包分发 | 内核放在数据目录的 `bin/`，由 `init` 子命令下载，或首次启动界面时询问后下载 |
| GeoData 打包在安装包里，启动时复制到数据目录 | `init` 子命令下载 `geoip.metadb` 和 `GeoSite.dat`，其余由内核在用到时下载 |
| 安装包由 Tauri 的打包流程生成 | cargo-dist 生成的 GitHub 工作流，发布 `.tar.xz` 包和安装脚本，见第 15 节 |
| flexi_logger 和 tracing | 一个自己实现的文件 logger |
| 订阅自动更新用延时队列逐个排期 | 一个任务每分钟检查，调度规则仍用上游的 `SubscriptionSchedule` |
| 应用常驻后台，订阅一直自动更新 | 界面退出后定时任务停止，由 `clash-verge-cli update` 配合 systemd 定时器或 cron 补上 |
| Tauri 的单实例插件 | 数据目录里的 `flock` 锁文件 |
| 内置的 Monaco 编辑器，规则、节点、代理组的可视化编辑器 | 外部编辑器，直接编辑 YAML。保存流程移植自 `cmd/save_profile.rs`，没有自动备份 |
| “打开文件”调用系统的默认程序 | 只读弹窗 |
| 二维码用 `qrcode.react` 画成 SVG | `qrcode` crate 算点阵，用半块字符画 |
| “更新（代理）”走系统代理 | 环境变量里的代理，没有就经内核的代理端口 |
| “局域网连接”只有 `allow-lan` 开关 | 另加监听地址（可多选，`127.0.0.1` 始终保留）、来源限制、代理验证，上游没有对应的界面 |
| 设置页的“当前配置”用编辑器组件只读显示 | 只读弹窗，内容来自 `Config::runtime_config_yaml()` |
| 应用自动更新 | 集成 `axoupdater` 库，提供 `upgrade` 子命令和设置页入口，不附带单独的更新器可执行文件，见第 8.10 节 |
| 界面的多语言文案 | 只有中文，文案取自上游的中文翻译 |
| 系统代理、TUN、托盘、热键、开机自启、备份、轻量模式、“Verge 高级设置”里除当前配置和升级程序外的各项 | 没有移植 |

后端的文件在开头的文档注释里注明了对应的上游路径，例如 `src/config/snapshot.rs` 的第一行是“移植自 clash-verge-rev `src-tauri/src/config/snapshot.rs`”。改动较大的文件（`core/manager/lifecycle.rs`、`feat/config.rs`、`feat/ports.rs` 等）还说明了与上游的差别。跟进上游的修改时可以按这个路径对照 `reference/` 里的源码。

## 15. 开发和测试

本项目只面向 Linux。在 macOS 上用 OrbStack 的虚拟机构建和测试，`scripts/vm.sh` 把源码同步进虚拟机再执行命令：

```sh
scripts/vm.sh cargo test --workspace
scripts/vm.sh cargo clippy --all-targets
scripts/vm.sh cargo build --release
```

workspace 里有 204 个测试。它们集中在不依赖内核进程的逻辑上：

- `crates/` 里随上游带来的测试：配置渲染、`Draft` 的事务、已选节点的恢复计划、订阅响应的解析、重试和定时任务。
- `src/` 里的测试：文件快照的恢复、只处理当前 generation 的内核退出、按套接字路径匹配内核进程、设置项到副作用的映射、端口冲突的判断、连接速度的计算、日志等级的筛选、表单的校验、文本按显示宽度的截断等。
- 这一版新增的：命令行参数的解析、网段的解析和包含关系、局域网设置的读写往返和本机通路、指定监听地址时追加的入站、旧版本 `bind-address` 的沿用、订阅文件的种类和结构检查、编辑器的选择顺序、局域网表单的回填和多选的互斥、`init` 的下载途径、GeoData 文件的查找规则、代理地址显示前去掉账号、无安装凭据时的发行来源和安装目录、升级客户端的代理配置、GitHub 令牌的选择、切换页面后清屏并强制整屏重绘、宽字符消失后强制刷新尾格。二维码的测试用开发依赖 `rqrr` 把画出来的半块字符还原成图像再解码，核对四种画法都能解回原链接。

内核的启动、接管、配置重载、升级这些涉及真实进程的流程没有自动化测试。它们是在虚拟机里用真实的 mihomo 内核手动验证的。单实例锁、`update` 和 `init` 子命令、外部编辑器的挂起和恢复、局域网设置对内核监听和验证行为的影响也是这样验证的。`init` 的代理路径用另一个 mihomo 进程当测试代理，从它的连接日志确认下载经过了它。`upgrade` 用隔离目录里的 0.1.0 测试二进制验证了从真实 GitHub Release 下载安装脚本并升级到 0.1.1、写出安装凭据、把二进制复制到别处后拒绝升级，还用本地测试代理确认 `https_proxy` 和 `http_proxy` 都被使用；经额度耗尽的代理确认会给出 403 限流提示，设置 `GITHUB_TOKEN` 后同一代理可以正常查询。界面的操作是这样做的：界面跑在 tmux 里，用 `send-keys` 操作、`capture-pane` 读屏，`EDITOR` 指向一个按预设内容改文件的脚本。

**发布**。发布用 cargo-dist 0.34.0。配置在 `dist-workspace.toml`：目标是 `x86_64-unknown-linux-gnu` 和 `aarch64-unknown-linux-gnu`，安装器只有 shell 脚本，安装到 `~/.local/bin`，托管在 GitHub Releases，`install-updater = false` 不生成单独的更新器（程序用 `axoupdater` 库升级自身，见第 8.10 节）。`Cargo.toml` 里的 `[profile.dist]` 继承 `release`，`repository` 字段给安装脚本提供下载地址。`.github/workflows/release.yml` 由 `dist generate` 生成，不手改；改了配置后重新生成，`dist generate --check` 可以确认两者一致。

推送版本号形式的标签（如 `v0.1.0`）触发发布：`plan` 算出要构建的目标，`build-local-artifacts` 在 `ubuntu-22.04` 和 `ubuntu-22.04-arm` 上各构建一份，`build-global-artifacts` 生成安装脚本、校验和和源码包，`host` 创建 GitHub Release 并上传。标签里的版本号必须与 `Cargo.toml` 的 `version` 一致。Pull Request 只运行 `dist plan`。

## 16. 扩展时从哪里入手

**加一个设置项**（例如一个新的 Clash 开关）：

1. 在 `tui/pages/settings.rs` 的 `Row` 和 `ENTRIES` 里加一行，写出它的显示值和说明。
2. 按键时往 `Out` 里放 `Action::PatchClash(Mapping)`。已有的 `feat::config::patch_clash` 会处理生成、校验、应用和回滚。
3. 如果这个字段内核只在启动时读取，在 `feat/config.rs` 的 `clash_effect` 里把它归到 `RestartCore`。
4. 如果是 `IVerge` 的新字段，在 `config/verge.rs` 里加字段，编译器会要求在 `verge_effect` 里决定它的副作用。

**加一个操作**：

1. 在 `tui/actions.rs` 的 `Action` 里加一个变体，在 `label()` 里给出说明（后台刷新类返回 `None`）。
2. 在 `run()` 里实现它，调用 `feat` 里的函数。需要新的后端逻辑就写在 `feat` 里。
3. 页面在处理按键时 `out.run(Action::...)`。
4. 帮助里的按键列表来自页面的 `hints()`，记得补上。

**给订阅菜单加一项**：

1. 在 `tui/pages/profiles.rs` 的 `MenuEntry` 里加一个变体和它的文案，放进 `REMOTE`、`LOCAL` 或 `GLOBAL`。
2. 在 `run_entry` 里实现。要编辑订阅目录里的文件就 `out.run(Action::EditFile(EditRequest::new(uid, 标题)))`，校验、应用和回滚由 `feat::profile_file::save` 处理。
3. 新的文件种类要在 `feat/profile_file.rs` 的 `Kind` 和 `check_structure` 里说明它的结构。

**加一个子命令**：在 `src/cli.rs` 的 `Command` 和 `parse` 里加一项，在 `main.rs` 里分发。会写数据目录的命令要先用 `instance::acquire` 拿锁，并决定碰到界面在运行时是等待、跳过还是报错。

**加一个页面**：

1. 在 `tui/app.rs` 的 `Page` 和 `Page::ALL` 里加一项。
2. 在 `tui/pages/` 里新建文件，实现 `render`、`key`、`hints`。
3. 在 `Pages` 的五个分发方法里加上分支。
4. 页面需要的数据放进 `Ctx`，由一个新的 `Action` 加载、一个新的 `AppEvent` 送回。

**实现系统代理或 TUN**。上游的对应代码在 `reference/clash-verge-rev/src-tauri/src/core/sysopt.rs` 和服务模式相关的模块里。TUN 需要内核有额外的权限，上游靠服务模式解决，移植时要先决定权限从哪里来。`render` 已经支持 `enable_tun`，`IVerge` 里也保留了 `enable_tun_mode` 字段。


