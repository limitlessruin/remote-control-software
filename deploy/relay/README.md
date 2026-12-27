# 公网信令与中继服部署指南（`rcs-relay`）

在任意一台有公网 IP 的 Linux 服务器（如你的 `peer-relay-cn`）上部署 `rcs-relay` 后，Windows / macOS / iOS / iPadOS 即可**彻底脱离 Tailscale**，通过设备号/在线设备列表实现 **局域网直连 → 公网 UDP 打洞 P2P → 公网加密中继兜底**。

## 需要开放的防火墙端口
* **TCP `29600`**：信令与在线设备列表
* **UDP `29601`**：STUN 公网地址探测 & 端到端加密 QUIC 中继转发

## 一键编译运行（Linux）
```bash
git clone https://github.com/limitlessruin/remote-control-software.git
cd remote-control-software
cargo build --release -p rcs-relay

# 前台测试运行
./target/release/rcs-relay --bind 0.0.0.0:29600 --udp-bind 0.0.0.0:29601 --token dev-secret
```

## 注册为 systemd 开机常驻服务
```bash
sudo cp target/release/rcs-relay /usr/local/bin/rcs-relay
sudo tee /etc/systemd/system/rcs-relay.service > /dev/null <<'EOF'
[Unit]
Description=RCS Public Signaling & Encrypted UDP Relay Server
After=network-online.target

[Service]
ExecStart=/usr/local/bin/rcs-relay --bind 0.0.0.0:29600 --udp-bind 0.0.0.0:29601 --token dev-secret
Restart=always
RestartSec=3

[Install]
WantedBy=multi-user.target
EOF

sudo systemctl daemon-reload
sudo systemctl enable --now rcs-relay
sudo systemctl status rcs-relay
```

## macOS 指定网卡与公网验证

当设备目录可用但中继握手超时，可以在 RCS 设置中勾选「指定 en0 网卡」，或在地址后添加 `@接口名`，例如 `1.13.141.84:29600@en0`。网卡必须实际存在并能访问服务器 IPv4 地址。配置只作用于 RCS 的信令和相关 QUIC 套接字，主机监听套接字也会限定网卡。更换网络后可以去掉后缀恢复系统路由。运行中的被控端需要停止再启动。

测试前设置环境变量 `RCS_TEST_RELAY` 和 `RCS_TEST_TOKEN`。在仓库根目录执行以下命令。

```sh
cargo test -p rcs-net --test live_relay -- --ignored --nocapture
```

该测试临时注册一台模拟设备，在同一台机器启动主控和被控，通过指定的真实服务器强制中继。测试检查设备发现、QUIC 握手、下一屏指令和模拟视频帧内容，不会采集桌面或实际切换显示器。
