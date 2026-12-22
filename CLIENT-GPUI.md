# GPUI 原生桌面客户端

`desktop-gpui/` 是 MulitGit 的 Rust + GPUI（基于 `gpui-kit 1.1` / 官方 `gpui 0.3`）原生 GPU 渲染桌面客户端，采用 **Go Sidecar 渐进式架构**：

- **界面层**：纯 Rust + GPUI 原生绘制，不再依赖系统 WebView 或 Electron。
- **业务后端**：继续复用现有 Go 后端（`internal/workbench`）的 Git 扫描、Diff、OpenAI 审查、提交与 PTY 终端逻辑。

## 已实现功能

- **多仓库树与监控目录管理**：原生系统目录选择器（`rfd`）添加/移除监控目录，实时展示各仓库分支、ahead/behind 与变更文件数。
- **变更审阅**：支持**统一 Diff / 并排 Diff** 切换、文本文件预览、按文件勾选提交及单文件撤销（Discard）。
- **AI 代码审查**：支持「当前文件 / 全部修改」范围切换、一键总结与多轮追问对话。
- **AI 辅助提交**：一键按配置模板生成 Conventional Commits 提交信息，多行编辑后直接提交所选文件。
- **内置仓库终端**：通过 WebSocket 对接 Go 后端 `/api/terminal` PTY，支持命令输入、`Ctrl+C`、重连及每 3 秒仓库状态自动同步。
- **模型设置面板**：可编辑并保存 `Base URL`、`模型名称`、`API Key`，支持一键测试模型连接。

## 本地运行与构建

### 1. 前置依赖

- **Rust**：最新 stable 工具链（`rustup update stable`）
- **Go 1.26+** 与 **Git 2.30+**（用于运行现有 Go 后端）
- **Linux 额外系统库**（Ubuntu/Debian）：
  ```sh
  sudo apt install pkg-config libfontconfig1-dev libxkbcommon-dev libxkbcommon-x11-dev \
    libxcb1-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
    libwayland-dev libvulkan-dev
  ```
- **macOS**：安装 Xcode Command Line Tools 即可（默认走 Metal 渲染）。
- **Windows**：安装 Visual Studio C++ Build Tools（MSVC 工具链，默认走 DirectX 11 渲染）。

### 2. 开发模式运行

在仓库根目录直接运行（客户端会自动拉起本机 Go 后端在空闲端口）：

```sh
cd desktop-gpui
cargo run
```

如果你已经手动启动了 Go 后端（如 `npm run dev:server`），也可以直接复用已有服务：

```sh
MULITGIT_URL=http://127.0.0.1:3210 cargo run
```

### 3. 生产构建

先构建 Go 后端二进制，再构建 GPUI 客户端 Release 版：

```sh
# 1. 在仓库根目录构建 Go 后端
npm run build:all

# 2. 构建 GPUI 客户端
cd desktop-gpui
cargo build --release
```

将构建出的 `mulitgit`（或 `mulitgit.exe`）与 `desktop-gpui/target/release/mulitgit-gpui` 放在同一目录即可直接启动（也可通过环境变量 `MULITGIT_BACKEND_BIN` 指定后端路径）。

## 目录结构

```text
desktop-gpui/
├── Cargo.toml
└── src/
    ├── main.rs      # 启动 Go Sidecar 并初始化 GPUI 窗口
    ├── sidecar.rs   # 自动寻找/拉起 Go 后端、健康检查与退出清理
    ├── api.rs       # 与 internal/workbench/api.go 对齐的强类型 HTTP 客户端
    ├── diff.rs      # 统一 Diff 与并排 Diff 解析器
    ├── terminal.rs  # 对接 /api/terminal 的 WebSocket PTY 客户端
    └── app.rs       # 三栏 GPUI 工作台主界面（仓库树 / Diff / AI / 提交 / 终端 / 设置）
```
