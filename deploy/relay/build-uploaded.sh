#!/usr/bin/env bash
set -euo pipefail

export PATH="$HOME/.cargo/bin:$PATH"
TOKEN="${RCS_TOKEN:-dev-secret}"
TCP_PORT="${RCS_TCP_PORT:-29600}"
UDP_PORT="${RCS_UDP_PORT:-29601}"

echo "==> [1/4] Public IP check:"
curl -sS --max-time 4 ifconfig.me || true
echo ""

echo "==> [2/4] Ensuring C compiler & Rust toolchain..."
if ! command -v cc >/dev/null 2>&1; then
  apt-get update -y
  DEBIAN_FRONTEND=noninteractive apt-get install -y build-essential pkg-config curl
fi

if ! command -v cargo >/dev/null 2>&1; then
  export RUSTUP_DIST_SERVER="https://mirrors.ustc.edu.cn/rust-static"
  export RUSTUP_UPDATE_ROOT="https://mirrors.ustc.edu.cn/rust-static/rustup"
  curl --proto '=https' --tlsv1.2 -sSf https://mirrors.ustc.edu.cn/rust-static/rustup/dist/x86_64-unknown-linux-gnu/rustup-init -o /tmp/rustup-init
  chmod +x /tmp/rustup-init
  /tmp/rustup-init -y --profile minimal --default-toolchain stable
  rm -f /tmp/rustup-init
  export PATH="$HOME/.cargo/bin:$PATH"
fi

echo "==> [3/4] Configuring crates.io mirror & building rcs-relay..."
mkdir -p "$HOME/.cargo"
cat > "$HOME/.cargo/config.toml" <<'EOF'
[source.crates-io]
replace-with = 'ustc-sparse'
[source.ustc-sparse]
registry = "sparse+https://mirrors.ustc.edu.cn/crates.io-index/"
EOF

cd /opt/rcs-src
cargo build --release -p rcs-relay
install -m 0755 target/release/rcs-relay /usr/local/bin/rcs-relay

echo "==> [4/4] Installing & starting systemd service..."
cat > /etc/systemd/system/rcs-relay.service <<EOF
[Unit]
Description=RCS Public Signaling & Encrypted UDP Relay Server
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=/usr/local/bin/rcs-relay --bind 0.0.0.0:${TCP_PORT} --udp-bind 0.0.0.0:${UDP_PORT} --token ${TOKEN}
Restart=always
RestartSec=3
LimitNOFILE=65535

[Install]
WantedBy=multi-user.target
EOF

systemctl daemon-reload
systemctl enable --now rcs-relay
systemctl restart rcs-relay
sleep 1
systemctl --no-pager status rcs-relay
ss -tulnp | grep -E "29600|29601" || true
echo "==> RCS_RELAY_DEPLOY_SUCCESS"
