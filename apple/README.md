# Apple Client & macOS Host (macOS / iOS / iPadOS)

本目录承载统一 Apple 原生工程，共用 `crates/rcs-ffi` 导出的 Rust QUIC + 协议核心。

## 目标能力

1. **macOS / iOS / iPadOS 主控端（Client）**：
   * 通过 `RcsClient`（UniFFI Swift 绑定）连接 Windows 或 macOS 被控端。
   * 视频解码：`VideoToolbox` (`CMVideoFormatDescriptionCreateFromH264ParameterSets` + `VTDecompressionSession`) 硬件解码 H.264 Annex-B -> `CVPixelBuffer`。
   * 视频渲染：`Metal` (`MTKView` + `CVMetalTextureCache`) 零拷贝 120Hz 渲染。
   * 音频播放：`AVAudioEngine` / `AVAudioPlayerNode` 播放 48kHz Stereo PCM s16le。
   * 输入交互：
     * **macOS**：绝对鼠标 + 游戏模式 `CGAssociateMouseAndMouseCursorPosition(false)` 相对鼠标 + 全键盘转 USB HID Usage + 蓝牙手柄 (`GCController`)。
     * **iPadOS / iOS**：触控手势（单指点击/拖动、双指右键/滚动）、外接妙控键盘与鼠标（`UIHoverGestureRecognizer` / `UIPointerInteraction` / `GCMouse`）、游戏手柄（`GCController`）与悬浮虚拟按键开关。

2. **macOS 被控端（Host，仅 macOS target）**：
   * 抓屏 + 抓音：`ScreenCaptureKit` (`SCStream`) 采集桌面与系统音频。
   * 硬件编码：`VideoToolbox` (`VTCompressionSession`) 实时低延迟 H.264 编码（关闭 B 帧 `kVTCompressionPropertyKey_AllowFrameReordering = false`，输出 Annex-B 字节流，IDR 内联 SPS/PPS）。
   * 传输：通过 `RcsHost` (`pushVideoFrame` / `pushAudioFrame`) 推送给远端客户端。
   * 输入注入：在 `RcsHostCallback.onInput` 中调用 `CGEvent` 注入鼠标与键盘事件（需系统辅助功能权限）。

## 构建 Rust FFI 与 Swift 绑定

在仓库根目录（macOS 上）运行：
```bash
./apple/scripts/build-xcframework.sh
```
该脚本会编译 `rcs-ffi`、通过 `uniffi-bindgen` 生成 Swift 绑定代码到 `apple/Sources/RcsFFI/`，并打包 `RcsFFI.xcframework`。
