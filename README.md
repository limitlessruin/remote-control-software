# Remote Control Software (RCS)

一款面向 **Windows / macOS / iOS / iPadOS**、兼顾 **高刷低延迟游戏串流** 与 **高清晰度远程办公** 的跨平台远控软件。

## 架构概览

* **共享核心（Rust）**：
  * `crates/rcs-protocol`：统一二进制协议（会话握手、视频/音频分片帧头、相对/绝对鼠标、键盘扫描码、手柄、剪贴板、文件元数据、流控/心跳）。
  * `crates/rcs-net`：基于 **QUIC (`quinn` + `rustls-ring`)** 的低延迟传输引擎。音视频帧走 **QUIC Unreliable Datagram**（MTU 分片 + 超时丢弃，零队头阻塞），控制指令/剪贴板/文件走 **QUIC Reliable Bidirectional Stream**。
  * `crates/rcs-relay`：轻量设备注册、在线发现与公网中继服务器（支持局域网 / Tailscale 直连优先，公网中继兜底）。
  * `crates/rcs-ffi`：基于 **UniFFI** 的跨平台 FFI 绑定，供 Apple 端（macOS / iOS / iPadOS）Swift 直接调用。
* **Windows 端（主控 + 被控）**：
  * `crates/rcs-win-host`：DXGI Desktop Duplication 高刷抓屏 + Windows Media Foundation 硬件 H.264 编码（直通 NVENC / AMF / QSV）+ WASAPI 系统音频采集 + `SendInput` 键鼠注入。
  * `crates/rcs-win-client`：原生 Win32 + D3D11 低延迟渲染窗口 + Media Foundation 硬件 H.264 解码 + WASAPI 音频播放 + 办公绝对鼠标 / 游戏指针锁定（相对鼠标）双模式切换。
* **Apple 端（`apple/`，macOS 主/被控 + iOS/iPadOS 主控）**：
  * 统一 SwiftUI + Metal 工程：
    * macOS 被控端：`ScreenCaptureKit` 抓屏抓音 + `VideoToolbox` 硬件 H.264 编码 + `CGEvent` 键鼠注入。
    * macOS / iOS / iPadOS 主控端：`VideoToolbox` 硬件解码 + `Metal` 零拷贝 120Hz 渲染 + 触控手势 / 外接键鼠（Pointer Lock）/ 蓝牙手柄映射。

## 快速开始（Windows MVP）

### 1. 启动被控端（Host）
```powershell
cargo run --release -p rcs-win-host -- --bind 0.0.0.0:29500 --fps 60 --bitrate-kbps 12000 --token dev-secret
```

### 2. 启动主控端（Client）
```powershell
# 本机回环或 Tailscale 直连（例如连到 Windows 或 macOS Host）
cargo run --release -p rcs-win-client -- --connect 127.0.0.1:29500 --token dev-secret
```

* 按 **`Right Alt + G`**（或 `F9`）切换「办公绝对光标模式」与「游戏相对鼠标锁定模式」。
* 按 **`Right Alt + Q`** 安全退出客户端。

### 3. 启动轻量信令/中继服（可选）
```powershell
cargo run --release -p rcs-relay -- --bind 0.0.0.0:29600
```

## 详细设计

请参阅 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。
