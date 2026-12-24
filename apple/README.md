# Apple Client & macOS Host (macOS / iOS / iPadOS)

本目录承载统一 Apple 原生工程（SwiftPM + XcodeGen），共用 `crates/rcs-ffi` 导出的 Rust QUIC + 协议核心。

## 工程结构

- `Sources/RcsFFI/`：由 `uniffi-bindgen` 生成的 Swift 绑定 (`rcs_ffi.swift`)
- `GeneratedHeaders/`：UniFFI C 头文件与 `module.modulemap` (`rcs_ffiFFI`)
- `Frameworks/RcsFFI.xcframework/`：编译后的多平台 Rust 静态库 XCFramework（已加入 `.gitignore`，运行脚本生成）
- `Sources/RcsAppleCore/`：跨 macOS 14+ / iOS & iPadOS 17+ 共享核心模块
  - `Video/H264AnnexBParser.swift`：Annex-B (`00 00 00 01`) ⇄ AVCC 长度前缀转换与 IDR 内联 SPS/PPS 封装
  - `Video/H264VideoToolboxDecoder.swift`：`VTDecompressionSession` 低延迟硬件 H.264 解码 -> NV12 `CVPixelBuffer`
  - `Video/MetalVideoView.swift`：`MTKView` + `CVMetalTextureCache` 零拷贝 120Hz ProMotion 等比缩放渲染
  - `Audio/PcmAudioPlayer.swift`：`AVAudioEngine` + `AVAudioPlayerNode` 低延迟 48kHz Stereo PCM s16le 播放
  - `Input/HidKeyMapper.swift`：macOS / iOS / iPadOS 键码 ⇄ USB HID Usage Page 0x07（含 Cmd ⇄ Ctrl 互换）
  - `Input/GamepadMonitor.swift`：`GCController` 蓝牙/USB 手柄映射
  - `Client/RcsClientController.swift`：封装 `RcsClient`、统计 HUD（FPS / RTT / Drop）与剪贴板同步
  - `Host/`（`#if os(macOS)`）：
    - `ScreenCaptureHost.swift`：`ScreenCaptureKit` 抓屏 + 48kHz Stereo 系统音频采集
    - `H264VideoToolboxEncoder.swift`：`VTCompressionSession` 零 B 帧低延迟 H.264 硬件编码（输出 Annex-B，IDR 内联 SPS/PPS）
    - `CGEventInputInjector.swift`：`CGEvent` 绝对/相对鼠标、滚轮与键盘注入
    - `RcsHostController.swift`：绑定 `RcsHost` 与权限状态检测
- `Sources/RcsApp/`：统一 SwiftUI App（macOS 主控 + 被控双模式，iOS/iPadOS 主控端含触控手势、外接键鼠、`GCMouse` 与虚拟快捷键栏）
- `Tests/RcsAppleCoreTests/`：协议/解码/编码/FFI 端到端单元测试

## 快速构建与运行

### 1. 生成 Rust FFI 绑定与 XCFramework
在仓库根目录运行：
```bash
# 如需构建 iOS / iPadOS 目标，请先安装 Rust iOS targets：
# rustup target add aarch64-apple-ios aarch64-apple-ios-sim

./apple/scripts/build-xcframework.sh
```

### 2. 使用 SwiftPM 构建、测试与运行 macOS 端
```bash
cd apple
swift build
swift test
swift run RcsApp
```

### 3. 生成 Xcode 工程（macOS + iOS/iPadOS `.app`）
```bash
cd apple
xcodegen generate
xcodebuild -project RCS.xcodeproj -scheme RCSMac -configuration Debug build CODE_SIGNING_ALLOWED=NO
```
> 若需部署到真机 iPhone / iPad，请在 `RCS.xcodeproj` 中选择您的 Apple Developer Signing Team，并先通过 `rustup target add aarch64-apple-ios aarch64-apple-ios-sim` + `./apple/scripts/build-xcframework.sh` 为 `RcsFFI.xcframework` 生成 iOS slice。
