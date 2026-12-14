# Basalt 轻量管理工具（Basalt Helper）

使用 **Rust + CPUI（0.3.0）** 编写的原生 Windows 轻量级 [Basalt](https://github.com/jesdga95/basalt) 推理引擎管理工具，单文件免安装，界面遵循 Windows 11 WinUI 3 / Fluent 2 深浅色设计规范。

项目最核心的特色是**全功能远程管理模式**：可将推理机（台式机 / GPU 工作站）上的 Basalt 完整托管给另一台电脑或浏览器远程控制——从启停进程、编辑配置、更新引擎、配置 CUDA / FFmpeg 到查看硬件与专家热力图，交互体验与本机操作一致。

![Basalt Helper 远程（软件模式）界面预览](docs/preview.png)

> 上图展示客户端通过 **远程（软件模式）** 接入远端主机后的实时控制画面：完整呈现远端显卡显存、系统内存、分层占用预估、模型控制、API Key 显隐复制以及右侧同步日志。

---

## 核心特色：本地与远程双端协同架构

程序顶部栏实时显示当前工作模式与连接状态，支持在「设置」中随时切换三种模式：

### 1. 本地模式（Host / 独立运行）
- 直接管理本机的 `basalt.exe` 进程、引擎版本库、模型扫描目录、CUDA 13 / FFmpeg 运行库与 `basalt_config.json`。
- **按需开启内嵌远程管理服务**（默认关闭，不额外占用端口）：
  - 支持仅本机访问（`127.0.0.1`）或允许局域网 / Tailscale 组网接入（`0.0.0.0`）。
  - **访问安全保护**：支持随机访问码路径前缀、自定义登录账号、PBKDF2-HMAC-SHA256（20 万轮随机盐）口令散列、连续失败 5 次自动锁定 IP 30 分钟，以及在设置页一键解除锁定或踢出全部在线会话。
  - **实时在线感知**：开启远程服务后，顶部状态栏会显示「已启动远程管理服务 · N 个客户端连接」，鼠标悬停可查看所有已接入客户端的 IP 地址、连接类型与最近活跃时间。

### 2. 远程（软件模式）—— 原生 C/S 深度远程控制
在一台日常主力电脑（如笔记本）上直接运行 `basalt-helper.exe`，填入服务端主机提供的地址（如 `http://host:9876/<访问码>`）与登录凭据，即可远程接管远端工作站：
- **全功能跨机管理**：在客户端原生界面透明完成远端 Basalt 进程启停 / 重启、模型一键加载与卸载、原生 `basalt_config.json` 线上编辑与格式化、远端引擎版本检查与镜像下载安装 / 切换 / 删除、远端模型选用、远端 CUDA 13 / FFmpeg 目录配置，以及由服务端安全转发的对话测试流。
- **双向自动同步与冲突保护**：本地桌面端、内嵌远程服务与远端客户端之间通过共享修订号与内容哈希保持自动双向同步。任一端修改引擎、模型、运行环境或原生配置后，另一端会自动同步更新（当编辑器有未保存修改时不会直接覆盖，而是弹出提醒由用户确认）；切换导航页面时也会自动刷新最新状态。
- **实时响应与断线友好提示**：客户端点击启停或加载按钮后界面立即切换加载态并高频同步服务端日志；若远端主机关机或网络中断，界面会隐藏底层套接字错误与路径前缀，以温和的「远程主机未连接」提示等待自动重连。
- **Web 浏览器兼容**：不运行桌面客户端时，手机或电脑浏览器打开同一远程地址也可完成登录与常用管理操作。

### 3. 远程（API模式）—— 零入侵直连 Basalt API
- 无需在服务端运行 `basalt-helper`，仅填写远端裸 Basalt API 地址（如 `http://192.168.1.100:8080`）与可选 API Key 即可接入。
- 自动隐藏仅宿主机可用的管理菜单（引擎 / 模型 / 运行环境 / 配置），保留基于 `/health`、`/status`、`/metrics` 的远端显卡显存与系统内存监测、一键 `/v1/load` `/v1/unload` 与对话测试。

---

## 功能模块详解

### 概览与实时遥测
- **模型接口与控制**：固定于概览页最顶部，「启动 Basalt / 停止」与「卸载模型 / 加载模型」分别合并为随当前运行状态切换的动态按钮，搭配「重启」与「Web 控制台」快捷入口；右侧展示 API 地址、自动识别的 API Key（支持明文显隐切换与一键复制）。
- **引擎与模型 / 显存与内存**：实时呈现当前模型名称、引擎版本与 PID、运行时长、上下文配置（含弹性 KV 上限）、显卡显存 / 温度 / 功耗及系统内存占用。
- **引擎侧指标**：采集 `/metrics` 接口中的解码与预填充速率、草稿命中率、前缀缓存命中率、首字延迟（TTFT）、并发队列与显存专家槽位占比。
- **分层占用预估**：根据 `.basalt` 模型包头信息与系统硬件容量，估算模型权重、KV 缓存与计算图在显存、内存与磁盘之间的分布。
- **MoE 专家分布热力图**：以全宽大图展示专家所在的存储层级（显存 / Peer / 内存 / SSD）与最近命中热度，跨层命中自动加亮提示。
- **硬件负载心跳图**：提供 CPU 负载、系统/服务端内存、磁盘吞吐、网络吞吐、GPU 负载与 GPU 显存 6 项实时折线图。

### 引擎管理
- 扫描指定引擎仓库目录下的 `basalt.exe` 并识别版本号，支持一键切换当前启用版本或安全删除旧版本。
- 通过 GitHub 接口或网页解析检查 `jesdga95/basalt` 最新正式版与预发布版，内置多个国内加速下载镜像，支持 SHA256 校验解压安装及手动导入本地压缩包。

### 模型管理
- 支持添加多个本地 `.basalt` 模型扫描目录或手动导入单个模型文件。
- 自动读取 `.basalt` 包头信息校验完整性，展示文件体积、量化格式（如 `nvfp4`）、总层数与专家数量，点击「在配置页使用」即可自动写回 `basalt_config.json` 并跳转。

### 运行环境（CUDA 13 / FFmpeg）
- 解决裸拉起 `basalt.exe` 时找不到依赖库导致退出（`0xC0000135`）的问题，启动前屏蔽系统缺失 DLL 阻塞弹窗。
- 自动在项目同级及常见子目录探测 CUDA 13 核心库（`cublasLt64_13.dll`、`cublas64_13.dll`、`cudart64_13.dll`）与 FFmpeg 共享库（`avcodec`、`avformat`、`avutil`），也支持手动指定目录；启动引擎时自动将引擎 `bin` 目录与探测到的运行库前置写入子进程 `PATH`；缺失时提供官方下载跳转入口。

### 原生 `basalt_config.json` 配置编辑器
- 直接读写原生配置文件，保存时完整保留所有原始参数，不私自增删字段。
- 默认采用带行号与语法着色的彩色可编辑视图，支持关键字高亮检索、实时 JSON 语法行列校验、一键格式化、外部修改检测与引擎运行中只读保护。

### API Key 自动识别
- 按以下优先级自动读取并传递给推理客户端与状态页：
  1. 工具「设置」页中手动填写的 API Key
  2. `basalt_config.json` 中的 `server.api-key` / `server.api_key`
  3. `basalt_config.json` 中的 `server.api-key-file` 指向文件
  4. 与配置文件或工作目录同级的 `api_key.txt` / `api-key.txt`
- 若本地未内联 `server.api-key` 且存在密钥文件，启动 `basalt.exe` 时自动附带 `--api-key-file` 参数。

### 对话测试、常驻日志与桌面集成
- **对话测试**：内置 OpenAI 兼容流式对话客户端，支持思考过程展示与单轮速度统计。
- **右侧常驻控制台日志**：跨页面展示工具日志与 Basalt 进程标准输出（可随时一键收起/展开），支持关键字搜索、仅看告警/错误、跨行拖拽选择复制与按 5MB 自动轮转归档。
- **原生桌面集成**：单文件 `.exe` 内嵌多分辨率应用图标，支持开机自启、最小化至系统托盘释放界面渲染缓冲、托盘快捷控制及 Windows 系统通知，内置简体中文、繁體中文、English、日本語与深浅色主题切换。

---

## 快速构建与测试

> 环境要求：Windows 10/11、Rust 工具链（`stable-x86_64-pc-windows-msvc`）以及 Windows SDK（用于 `build.rs` 编译嵌入 `.exe` 图标与版本信息）。

```powershell
# 运行单元测试与环回集成测试
cargo test

# 联机回归测试（需自行提供目标 Basalt 地址与密钥）
$env:BASALT_TEST_URL = "http://127.0.0.1:8080"
$env:BASALT_TEST_KEY = "your-api-key"
cargo test live_server_ -- --ignored --nocapture

# 构建单文件发布版
cargo build --release
```

编译产物位于 `target\release\basalt-helper.exe`，可复制到任意目录直接双击运行；运行配置、状态与日志均保存在可执行文件同目录（已在 `.gitignore` 中排除）。

## 致谢与参考仓库

本项目的诞生与设计受益于以下优秀开源项目与社区生态，在此致以诚挚感谢：

- **功能参考与原版灵感**：[Hjialiang/basalt-launcher](https://github.com/Hjialiang/basalt-launcher)（Apache-2.0）—— 本项目的功能定位与交互设计主要参考了 `basalt-launcher`，并基于原生 Rust 进行了重写与扩展。
- **推理引擎上游**：[jesdga95/basalt](https://github.com/jesdga95/basalt)（MIT）—— 提供了高性能推理引擎内核、OpenAI 兼容 API、`/v1/load` `/v1/unload`、`/status` 与 `/metrics` 接口。
- **原生 UI 框架**：[DEEIX-AI/cpui](https://github.com/DEEIX-AI/cpui)（Apache-2.0）—— 提供跨平台轻量 GPU 原生桌面 UI、`cpui-desktop` 系统托盘与 `cpui-notify` 系统通知能力。
- **核心 Rust 依赖生态**：[nvml-wrapper](https://github.com/Cjp10/nvml-wrapper)、[sysinfo](https://github.com/GuillaumeGomez/sysinfo)、[tiny_http](https://github.com/tiny-http/tiny-http)、[ureq](https://github.com/algesten/ureq)、[serde](https://github.com/serde-rs/serde) 等开源库。

## 开源协议

本项目基于 [Apache License 2.0](LICENSE) 协议开源，第三方致谢声明见 [NOTICE](NOTICE)。
