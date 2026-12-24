#!/usr/bin/env bash
set -euo pipefail

TOKEN="${RCS_TOKEN:-dev-secret}"
TCP_PORT="${RCS_TCP_PORT:-29600}"
UDP_PORT="${RCS_UDP_PORT:-29601}"
REPO_URL="https://github.com/limitlessruin/remote-control-software.git"
SRC_DIR="/opt/rcs-src"

echo "==> [1/4] Checking Rust toolchain..."
if ! command -v cargo >/dev/null 2>&1; then
  export RUSTUP_DIST_SERVER="https://mirrors.ustc.edu.cn/rust-static"
  export RUSTUP_UPDATE_ROOT="https://mirrors.ustc.edu.cn/rust-static/rustup"
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
  # shellcheck disable=SC1091
  source "$HOME/.cargo/env"
fi

echo "==> [2/4] Fetching remote-control-software source..."
if [ -d "$SRC_DIR/.git" ]; then
  git -C "$SRC_DIR" fetch origin main
  git -C "$SRC_DIR" reset --hard origin/main
else
  git clone --depth 1 "$REPO_URL" "$SRC_DIR"
fi

echo "==> [3/4] Building rcs-relay (release)..."
mkdir -p "$HOME/.cargo"
if [ ! -f "$HOME/.cargo/config.toml" ]; then
  cat > "$HOME/.cargo/config.toml" <<'EOF'
[source.crates-io]
replace-with = 'rsproxy-sparse'
[source.rsproxy-sparse]
registry = "sparse+https://rsproxy.cn/index/"
EOF
fi
cd "$SRC_DIR"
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
echo ""
echo "==> Done! rcs-relay is listening on TCP :${TCP_PORT} and UDP :${UDP_PORT}"
