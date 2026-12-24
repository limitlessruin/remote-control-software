# RCS 技术架构与协议规范

本文档定义 Windows 端与 Apple 端（macOS / iOS / iPadOS）共享的传输协议、媒体格式与交互契约，确保跨平台 100% 互通。

## 1. 传输通道设计（QUIC）

每个会话建立 1 条 QUIC 连接（ALPN: `rcs/1`，TLS 1.3 加密，MVP 阶段支持预共享 Token 鉴权 + 自签名证书指纹校验）：

1. **Control Stream（双向可靠流，客户端发起的首条 Bi-Stream）**
   * 帧格式：`[u32 big-endian length][bincode(ControlMessage)]`
   * 承载内容：
     * `Hello` / `HelloAck`（协商协议版本、Token 鉴权、画面分辨率、目标帧率、码率、编码格式、模式：办公/游戏）
     * `InputEvent`（绝对鼠标、相对鼠标、按键、滚轮、键盘 HID/ScanCode、手柄状态）
     * `ClipboardSync`（剪贴板文本同步）
     * `RequestKeyFrame`（客户端丢包或刚连接时立即请求 IDR 关键帧）
     * `Ping` / `Pong`（微秒级 RTT 测算）
     * `StreamConfigUpdate`（动态调整码率、帧率、清晰度模式）

2. **Media Datagrams（不可靠 QUIC Datagram）**
   * 无队头阻塞，适用于视频与音频实时帧。
   * 单包二进制头（固定 22 字节，Big-Endian，零序列化开销）：
     ```
     Offset  Size  Field
     0       1     kind        (1 = Video, 2 = Audio)
     1       1     codec       (1 = H264 Annex-B, 2 = HEVC Annex-B, 10 = PCM s16le 48kHz stereo, 11 = Opus)
     2       1     flags       (bit0 = KeyFrame/IDR, bit1 = EndOfFrame)
     3       1     reserved    (0)
     4       4     frame_id    (u32 递增帧序号)
     8       8     timestamp_us(u64 采集时间戳，微秒)
     16      2     frag_index  (u16 当前分片序号，0-based)
     18      2     frag_count  (u16 本帧总分片数)
     20      2     payload_len (u16 分片有效载荷字节数)
     22      N     payload     (原始编码分片数据)
     ```
   * **分片与重组策略**：
     * 默认单分片 payload 上限为 `1100` 字节（适配 QUIC 1200+ MTU 与 Tailscale WireGuard 1280 MTU，避免 IP 层二次分片！）。
     * 接收端维护滑动窗口（保留最近 8 帧的重组槽位）；旧帧不完整直接丢弃，**永不阻塞新帧**；当连续丢帧或 IDR 丢失时，通过 Control Stream 发送 `RequestKeyFrame`。

## 2. 跨平台媒体格式契约（核心互通标准）

为了确保 Windows（Media Foundation / NVENC）与 Apple（VideoToolbox / ScreenCaptureKit）无缝互通：

* **视频编码（Phase 1 必选）**：**H.264 Annex-B**（Baseline/Main/High Profile，关闭 B 帧 `b_frames = 0` 实现零重排延迟）。
  * 每个 **IDR 关键帧（`flags & 0x01 != 0`）必须内联携带 SPS 与 PPS**（以 `00 00 00 01` start code 分隔），确保客户端任意时刻接入或丢包恢复后都能立即解码。
* **视频编码（Phase 2 扩展）**：**HEVC (H.265) Annex-B**（VPS/SPS/PPS 内联于 IDR），用于 4K 120fps 与高压缩比场景。
* **音频格式**：
  * Phase 1 快速打通：`PCM s16le 48kHz Stereo`（每包 10ms = 480 samples = 1920 bytes，或 5ms = 960 bytes，单 Datagram 直达，延迟极低；局域网/Tailscale 仅需 1.5 Mbps）。
  * Phase 2 公网优化：`Opus 48kHz Stereo`（64~128 kbps）。

## 3. 键鼠与输入坐标契约

* **办公模式（Absolute Pointer）**：
  * 坐标归一化为 `x: f32` ∈ `[0.0, 1.0]`，`y: f32` ∈ `[0.0, 1.0]`，屏蔽不同显示器 DPI/Retina 缩放差异。
* **游戏模式（Relative Pointer / Pointer Lock）**：
  * 发送未加速的原始增量 `dx: i32, dy: i32`，直接映射为 Windows `MOUSEEVENTF_MOVE` 或 macOS 相对位移。
* **键盘编码**：
  * 统一使用 **USB HID Usage Page 0x07 Keycode (`u16`)**，客户端与被控端各自做本机 Scancode / VirtualKey / Carbon KeyCode 映射，彻底解决 Windows 与 macOS/iPadOS 键码差异（并支持自动映射 Cmd <-> Ctrl/Win 选项）。

## 4. Apple 端与 Rust 核心的集成方式（`crates/rcs-ffi`）

`crates/rcs-ffi` 通过 `uniffi` 导出简洁的高层接口给 Swift：
* `RcsClientHandle`：连接远端 Host、接收完整重组后的视频帧（H.264 Annex-B 字节流 + `is_keyframe` + `timestamp_us`）与音频帧、发送键鼠/手柄/剪贴板事件、请求关键帧、获取实时 RTT/FPS/丢包统计。
* `RcsHostHandle`（供 macOS 被控端调用）：监听 QUIC 端口、将 `ScreenCaptureKit + VideoToolbox` 编好的 H.264 Annex-B 帧和音频帧推送给已连接客户端、通过回调把收到的 `InputEvent` 交给 `CGEvent` 注入。

这样 Apple 端**完全不需要自己写 QUIC、分片重组、协议序列化或信令逻辑**，只需专注做好 `ScreenCaptureKit`、`VideoToolbox`、`Metal`、`SwiftUI` 和 `iPadOS` 触控/外接键鼠体验！
