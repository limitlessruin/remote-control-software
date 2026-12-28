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

## 设备工具

两端都需要使用支持工具连接的 RCS 版本。Apple 端请先运行 `apple/scripts/build-xcframework.sh` 重新生成原生库，再编译应用。

1. 被控端开启系统 SSH 服务（本机 TCP 22）并允许指定系统账号使用密码登录。Windows 可使用 OpenSSH Server，macOS 可使用「远程登录」。无需在路由器上转发 22 端口。
2. 两端配置相同的自定义 RCS 连接密码。被控端开启 RCS 被控服务，并在「设置」中勾选「允许 SSH 工具」。此开关默认关闭，退出应用后重置。开启后持有 RCS 密码的客户端可连接本机 SSH 服务，系统看到的来源为本地回环地址。可在侧栏查看连接数，关闭开关会断开所有工具连接。
3. 主控端选择设备，在预览图下打开工具。核对远端 SSH 主机指纹，再输入远端系统账号和密码。工具通过独立的 RCS 连接使用 SSH，沿用直连、P2P 和中继设置。系统密码不会写入配置。

- **文件传输**需要远端支持 SFTP。可输入绝对路径、创建目录、多选普通文件双向传输。传输支持暂停、继续和取消，遇同名文件会停止该任务。下载目标磁盘需支持硬链接。网络异常中断时，远端可能留有未完成的 `.rcs-*.part` 临时文件。
- **终端**通过 SSH 分配伪终端，会话列表支持同时打开多个会话。返回列表会保留正在运行的会话。
- **端口映射**使用 SSH 本地 TCP 转发，只监听 `127.0.0.1`。目标地址由远端解析，需远端 SSH 服务允许转发。监听成功仅表示本地端口可用，实际访问时才会连接目标。

同一台设备的工具共用一次登录。最小化会保留连接，关闭工具会结束会话、传输和映射。桌面画质、路由和复制标识入口位于设备详情页。

常规测试使用 `cargo test --workspace`。安装 Python 的 `asyncssh` 后可运行 `cargo test -p rcs-tools --test loopback -- --ignored`，使用独立的本机测试服务验证文件传输、终端、端口转发和权限撤销。

## 详细设计

请参阅 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

## 许可证

本项目以 [MIT](LICENSE) 许可证发布。应用包含的第三方组件见 [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt)。
