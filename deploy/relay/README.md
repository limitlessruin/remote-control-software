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
