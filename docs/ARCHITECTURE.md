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
     0       1     kind        (1 = Video, 2 = Audio, 3 = Padding, 0x10 = 到达反馈，格式见 1.1)
     1       1     codec       (1 = H264 Annex-B, 2 = HEVC Annex-B, 10 = PCM s16le 48kHz stereo, 11 = Opus)
     2       1     flags       (bit0 = KeyFrame/IDR, bit1 = EndOfFrame, bit2 = 载荷后附带传输序号)
     3       1     reserved    (0)
     4       4     frame_id    (u32 递增帧序号)
     8       8     timestamp_us(u64 采集时间戳，微秒)
     16      2     frag_index  (u16 当前分片序号，0-based)
     18      2     frag_count  (u16 本帧总分片数)
     20      2     payload_len (u16 分片有效载荷字节数)
     22      N     payload     (原始编码分片数据)
     22+N    2     sequence    (u16 传输序号，仅当 flags bit2 置位)
     ```
   * **分片与重组策略**：
     * 默认单分片 payload 上限为 `1100` 字节（适配 QUIC 1200+ MTU 与 Tailscale WireGuard 1280 MTU，避免 IP 层二次分片！）。
     * 接收端维护滑动窗口（保留最近 8 帧的重组槽位）；旧帧不完整直接丢弃，**永不阻塞新帧**；当连续丢帧或 IDR 丢失时，通过 Control Stream 发送 `RequestKeyFrame`。

### 1.1 带宽自适应

发送端根据接收端的到达反馈估计带宽，并让编码器跟随。实现位于 `crates/rcs-net/src`：`bandwidth/`（估计与探测，不碰网络和时钟）、`feedback.rs`（报文）、`media_link.rs`（每个客户端一个发送队列）、`quic_rate.rs`（代替 CUBIC 决定 QUIC 窗口）。

* **协商**：客户端在 `Hello` 的 bincode 之后追加 `"RCSF"` + `u32` 特性位（bit0 = 会发送到达反馈，bit1 = 能解码 Opus）。旧主机忽略多余字节。
* **启用条件**：客户端声明了该特性，且主机在客户端连接之前调用过 `HostMediaSender::set_max_video_bitrate`。否则保持原有行为：固定码率、不带序号。
* **反馈**：客户端每 50 ms 用 Datagram 报告一次（Big-Endian）：
  ```
  Offset  Size  Field
  0       1     kind        (0x10)
  1       1     reserved    (0)
  2       2     base        (u16 第一项对应的传输序号)
  4       2     count       (u16 项数，最多 500)
  6       8     first       (u64 首个到达时间，单位 50 微秒，接收端时钟)
  14      2×N   delta       (i16 与上一个已到达包的时间差，单位 50 微秒；-32768 = 未到达)
  ```
* **探测**：连接建立、码率恢复、静止后重新运动以及长时间未探测时，用一小段更高速率的数据测试余量；没有画面可发时用 Padding（kind 3）填充，接收端只记录到达、不解码。
* **编码器**：主机每帧读取 `video_bitrate_kbps()`，变化超过 4% 时更新编码器。所有客户端共用一个编码器，因此以最慢的客户端为准；超过约 1 秒没有反馈的客户端不参与比较。
* **排队**：单向延迟持续高出基线 50 ms 以上时视为链路已满，目标降到实际送达速率以下，并暂时按目标的 75% 编码和发送，直到队列排空。
* **积压**：待发视频超过 0.4 秒时丢弃新帧，排空后请求关键帧。音频始终优先。

## 2. 跨平台媒体格式契约（核心互通标准）

为了确保 Windows（Media Foundation / NVENC）与 Apple（VideoToolbox / ScreenCaptureKit）无缝互通：

* **视频编码（Phase 1 必选）**：**H.264 Annex-B**（Baseline/Main/High Profile，关闭 B 帧 `b_frames = 0` 实现零重排延迟）。
  * 每个 **IDR 关键帧（`flags & 0x01 != 0`）必须内联携带 SPS 与 PPS**（以 `00 00 00 01` start code 分隔），确保客户端任意时刻接入或丢包恢复后都能立即解码。
* **视频编码（Phase 2 扩展）**：**HEVC (H.265) Annex-B**（VPS/SPS/PPS 内联于 IDR），用于 4K 120fps 与高压缩比场景。
* **音频格式**：
  * 网络上传输 `Opus 48kHz Stereo`：每帧 10 ms，128 kbps（含包头约 200 kbps），低延迟模式（额外 2.5 ms），单 Datagram。编解码都在 `crates/rcs-net/src/opus.rs`，平台代码只处理 PCM。
  * 主机交出、客户端收到的都是 `PCM s16le 48kHz Stereo`（每块 10 ms = 480 samples = 1920 bytes）。
  * Windows 声卡不是 48 kHz 时，采集和播放两侧都由 `crates/rcs-win/src/resample.rs` 转换采样率。
  * Windows 被控端是多声道输出时，由 `crates/rcs-win/src/downmix.rs` 混成立体声：中置和环绕声道各降 3 dB，低音炮声道不混入，过载时短暂降低音量。
  * 没有声明 Opus 特性的旧客户端仍收到 PCM（约 1.6 Mbps）；同一主机可同时服务两种客户端，帧序号各自独立。
  * 客户端根据帧序号发现丢包，不超过 50 ms 的缺口由解码器补偿。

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
