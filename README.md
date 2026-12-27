# Remote Control Software (RCS)

一款面向 **Windows / macOS / iOS / iPadOS**、兼顾 **高刷低延迟游戏串流** 与 **高清晰度远程办公** 的跨平台远控软件。

## 架构概览

* **共享核心（Rust）**：
  * `crates/rcs-protocol`：统一二进制协议（会话握手、视频/音频分片帧头、相对/绝对鼠标、键盘扫描码、手柄、剪贴板、文件元数据、流控/心跳）。
  * `crates/rcs-net`：基于 **QUIC (`quinn` + `rustls-ring`)** 的低延迟传输引擎。音视频帧走 **QUIC Unreliable Datagram**（MTU 分片 + 超时丢弃，零队头阻塞），控制指令/剪贴板/文件走 **QUIC Reliable Bidirectional Stream**。
  * `crates/rcs-relay`：轻量设备注册、在线发现与公网中继服务器（支持局域网 / Tailscale 直连优先，公网中继兜底）。
  * `crates/rcs-ffi`：基于 **UniFFI** 的跨平台 FFI 绑定，供 Apple 端（macOS / iOS / iPadOS）Swift 直接调用。
* **统一前端 UI（`ui/` → React + TypeScript + Vite 单文件产物）**：
  * Windows / macOS / iOS / iPadOS 共用同一套前端源码（`ui/src/`），构建后生成自包含单文件 `ui/dist/index.html`，自动同步至各端原生 WebView（Windows `wry` WebView2、Apple `WKWebView`）。
  * 串流画面继续保留各端原生硬件渲染（Windows Win32 + Media Foundation、Apple Metal + VideoToolbox），兼顾 UI 100% 统一与 120Hz 低延迟串流。
* **Windows 一体化应用（`crates/rcs-win` → `RCS.exe`）**：
  * 单文件图形界面应用，内嵌统一 Web UI（`tao` + `wry` WebView2），同时内置「远程控制（主控）」与「本机被控」双角色：
    * **被控能力**：DXGI Desktop Duplication 高刷抓屏 + Windows Media Foundation 硬件 H.264 编码（直通 NVENC / AMF / QSV）+ WASAPI 系统音频采集 + `SendInput` 键鼠注入。
    * **主控能力**：原生 Win32 串流窗口 + Media Foundation 硬件 H.264 解码 + WASAPI 音频播放 + `F9` 一键切换办公绝对鼠标 / 游戏指针锁定模式。
    * **自动化支持**：同样支持 `--headless-host` 与 `--connect <IP:PORT>` 无头/直连模式。
* **Apple 一体化应用（`apple/` → `RCSMac.app` / `RCSiOS.app`）**：
  * 内嵌同一套统一 Web UI（`WKWebView`）+ 原生 SwiftUI / Metal 串流层：
    * macOS 被控：`ScreenCaptureKit` 抓屏抓音 + `VideoToolbox` 硬件 H.264 编码 + `CGEvent` 键鼠注入。
    * macOS / iOS / iPadOS 主控：`VideoToolbox` 硬件解码 + `Metal` 零拷贝 120Hz 渲染 + 触控手势 / 外接键鼠 / 蓝牙手柄映射。

## 快速开始

### 1. 构建统一前端（修改 UI 后执行一次，全端同步）

```bash
cd ui
npm install
npm run build   # 生成 ui/dist/index.html 并同步到 apple/Resources/WebUI/index.html
```

更改 Rust 或前端依赖后，先更新第三方版权声明再构建前端（`npm ci` 之后执行；全文显示在应用的「设置 → 第三方软件许可」）：

```bash
python3 scripts/third-party-licenses.py   # 生成 THIRD_PARTY_LICENSES.txt，加 --check 只检查是否过期
```

### 2. 编译 Windows（`RCS.exe`）

```powershell
# 编译一体化图形应用 RCS.exe（零外部 DLL 依赖）
cargo build --release -p rcs-win

# 直接启动图形界面（也可双击 target\release\RCS.exe）
.\target\release\RCS.exe
```

可选无头/直连命令行模式：
```powershell
# 无头被控模式
.\target\release\RCS.exe --headless-host --bind 0.0.0.0:29500 --fps 60 --bitrate-kbps 12000 --token dev-secret

# 直连指定主机
.\target\release\RCS.exe --connect 100.99.47.98:29500 --token dev-secret
```

## 详细设计

请参阅 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

## 许可证

本项目以 [MIT](LICENSE) 许可证发布。应用包含的第三方组件见 [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt)。
