# Basalt 轻量管理工具（Basalt Helper）

使用 **Rust + CPUI（0.3.0）** 编写的原生 Windows 轻量级 [Basalt](https://github.com/jesdga95/basalt) 推理引擎管理工具，单文件免安装，界面遵循 Windows 11 WinUI 3 / Fluent 2 深浅色设计规范。

![Basalt Helper 界面预览](docs/preview.png)

## 核心特性

- **单文件、低占用、原生桌面体验**：发布产物仅单个 `.exe`（无 Python 运行时与浏览器内核套壳），内嵌多分辨率应用图标；关闭主窗口可按配置最小化至系统托盘并释放界面渲染缓冲。
- **一键加载 / 卸载与实时遥测**：主界面与系统托盘均支持一键调用 `/v1/unload` 与 `/v1/load`，释放或重新加载显存与内存；概览页集成 GPU/CPU/内存/磁盘/网络/解码速率实时曲线、`MoE` 专家分布图及显存/内存/读盘分层占用预估。
- **原生 `basalt_config.json` 彩色可编辑配置**：直接读写原生配置文件，不私自增删运行字段；默认采用带行号与语法着色的彩色编辑视图，支持关键字高亮查找、实时 JSON 语法定位校验、一键格式化与运行中只读保护。
- **右侧常驻控制台日志**：跨页面持续展示在窗口右侧（可从顶栏一键收起/展开），支持关键字过滤、仅看告警/错误、跨行拖拽选区复制以及本地/远程日志实时同步。
- **三种连接模式（顶部实时显示连接状态）**：
  1. **本地模式**：管理本机 `basalt.exe`、引擎下载与本地模型目录；可按需手动开启**内嵌远程管理服务**（默认关闭不占用端口，开启后使用随机访问码前缀、PBKDF2-HMAC-SHA256 账号密码认证及防爆破锁定）。
  2. **远程（软件模式）**：连接远端设备开启了远程管理服务的 `basalt-helper`，在本地原生界面透明完成远端引擎启停、配置修改、版本检查下载、模型切换、硬件监测、日志同步与对话代理。
  3. **远程（API模式）**：仅直连远端裸 Basalt API 地址（如 `http://192.168.1.100:8080`），自动隐藏宿主机专属配置页，保留状态监测、加载/卸载与对话测试。
- **四语国际化与双主题**：内置简体中文、繁體中文、English、日本語，支持深色 / 浅色 / 跟随系统切换。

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
