import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Copy,
  FileText,
  Gamepad2,
  Globe,
  Laptop,
  LayoutGrid,
  Link2,
  Monitor,
  Play,
  Plus,
  RefreshCw,
  Settings,
  Smartphone,
  Star,
  Tablet,
  Users,
  X,
} from "lucide-react";
import brandLogoUrl from "./assets/icon_64.png";
import heroBannerUrl from "./assets/hero_banner.jpg";
import { MobileHome } from "./MobileHome";
import { DEFAULT_STATE, sendNativeAction } from "./bridge";
import type {
  RcsAppState,
  SavedDevice,
  StreamProfile,
  UnifiedDevice,
} from "./types";

type NavView =
  | { kind: "device"; key: string }
  | { kind: "allDevices" }
  | { kind: "assist" }
  | { kind: "favorites" }
  | { kind: "settings" }
  | { kind: "logs" };

function platformName(platform: string): string {
  const p = platform.toLowerCase();
  if (p.includes("mac") || p.includes("darwin")) return "macOS";
  if (p.includes("ios") || p.includes("ipad") || p.includes("iphone"))
    return "iOS / iPadOS";
  if (p.includes("win")) return "Windows";
  return "桌面设备";
}

function PlatformIcon({
  platform,
  size = 12,
}: {
  platform: string;
  size?: number;
}) {
  const p = platform.toLowerCase();
  if (p.includes("mac") || p.includes("darwin")) return <Laptop size={size} />;
  if (p.includes("ipad")) return <Tablet size={size} />;
  if (p.includes("ios") || p.includes("iphone"))
    return <Smartphone size={size} />;
  return <LayoutGrid size={size} />;
}

export function App() {
  const [state, setState] = useState<RcsAppState>(DEFAULT_STATE);
  const mobile = state.platform === "ios";
  const [nav, setNav] = useState<NavView>({ kind: "allDevices" });
  const [myDevicesExpanded, setMyDevicesExpanded] = useState(true);
  const [assistExpanded, setAssistExpanded] = useState(true);
  const [showAddModal, setShowAddModal] = useState(false);
  const [toast, setToast] = useState<string | null>(null);
  const toastTimer = useRef<number | null>(null);
  const autoSelectedOnce = useRef(false);

  // Assist form local state
  const [assistDeviceId, setAssistDeviceId] = useState("");
  const [assistToken, setAssistToken] = useState("");
  const [assistProfile, setAssistProfile] = useState<StreamProfile>("balanced");
  const [directAddr, setDirectAddr] = useState("");

  // Add device modal local state
  const [newName, setNewName] = useState("");
  const [newPlatform, setNewPlatform] = useState("windows");
  const [newDeviceId, setNewDeviceId] = useState("");
  const [newAddr, setNewAddr] = useState("");
  const [newToken, setNewToken] = useState("");

  // Host port draft
  const [hostPortDraft, setHostPortDraft] = useState("29500");

  const logsEndRef = useRef<HTMLDivElement | null>(null);

  const showToast = (msg: string) => {
    setToast(msg);
    if (toastTimer.current) window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => setToast(null), 2600);
  };

  useEffect(() => {
    window.__rcsOnState = (incoming) => {
      try {
        const parsed: RcsAppState =
          typeof incoming === "string" ? JSON.parse(incoming) : incoming;
        setState(parsed);
      } catch {
        // ignore malformed updates
      }
    };
    window.__rcsOnToast = (msg) => {
      showToast(msg);
    };
    sendNativeAction({ type: "getState" });

    return () => {
      window.__rcsOnState = undefined;
      window.__rcsOnToast = undefined;
    };
  }, []);

  useEffect(() => {
    setHostPortDraft(String(state.config.hostPort));
    if (!assistToken && state.config.token) {
      setAssistToken(state.config.token);
    }
  }, [state.config.hostPort, state.config.token]);

  const showLocalDeviceInfo = state.platform !== "windows";

  const devices: UnifiedDevice[] = useMemo(() => {
    const list: UnifiedDevice[] = [];
    const matchedSaved = new Set<string>();

    const isLocalDeviceId = (deviceId?: string | null) =>
      Boolean(deviceId) && deviceId === state.host.deviceId;
    const isLocalAddress = (address: string) =>
      /^(?:127\.\d+\.\d+\.\d+|localhost|\[::1\]):/i.test(address.trim());
    const savedDevices = showLocalDeviceInfo
      ? state.savedDevices
      : state.savedDevices.filter(
          (sd) => !isLocalDeviceId(sd.deviceId) && !isLocalAddress(sd.address)
        );

    for (const peer of state.onlinePeers) {
      const isSelf = state.host.supported && isLocalDeviceId(peer.deviceId);
      if (!showLocalDeviceInfo && isLocalDeviceId(peer.deviceId)) continue;
      const saved = savedDevices.find((sd) => sd.deviceId === peer.deviceId) ??
        savedDevices.find((sd) => !sd.deviceId && !matchedSaved.has(sd.id) &&
          sd.name.toLowerCase() === peer.name.toLowerCase());
      if (saved) matchedSaved.add(saved.id);

      list.push({
        key: `online:${peer.deviceId}`,
        name: isSelf ? `${peer.name} (本机)` : peer.name,
        platform: peer.platform,
        online: true,
        deviceId: peer.deviceId,
        directAddr:
          saved && saved.address ? saved.address : peer.lanAddrs[0] ?? null,
        token: saved?.token || state.config.token,
        profile: saved?.profile || "balanced",
        savedId: saved?.id ?? null,
        isSelf,
      });
    }

    for (const sd of savedDevices) {
      if (matchedSaved.has(sd.id)) continue;
      const isLoopback = sd.address.startsWith("127.0.0.1:");
      list.push({
        key: `saved:${sd.id}`,
        name: sd.name,
        platform: sd.platform,
        online: isLoopback && state.host.running,
        deviceId: sd.deviceId ?? null,
        directAddr: sd.address || null,
        token: sd.token || state.config.token,
        profile: sd.profile || "balanced",
        savedId: sd.id,
        isSelf: isLoopback,
      });
    }

    return list;
  }, [state.onlinePeers, state.savedDevices, state.host, state.config.token, showLocalDeviceInfo]);

  // Auto-select first online/saved device once on startup
  useEffect(() => {
    if (mobile) return;
    if (!autoSelectedOnce.current && devices.length > 0 && nav.kind === "allDevices") {
      autoSelectedOnce.current = true;
      const preferred =
        devices.find((d) => d.online && !d.isSelf) ??
        devices.find((d) => d.online) ??
        devices[0];
      if (preferred) {
        setNav({ kind: "device", key: preferred.key });
      }
      return;
    }

    if (nav.kind === "device" && !devices.some((d) => d.key === nav.key)) {
      if (devices.length > 0) {
        setNav({ kind: "device", key: devices[0].key });
      } else {
        setNav({ kind: "allDevices" });
      }
    }
  }, [devices, nav, mobile]);

  useEffect(() => {
    if (nav.kind === "logs") {
      logsEndRef.current?.scrollIntoView({ behavior: "auto" });
    }
  }, [nav.kind, state.logs.length]);

  const activeDevice: UnifiedDevice | null = useMemo(() => {
    if (nav.kind === "device") {
      return devices.find((d) => d.key === nav.key) ?? null;
    }
    return devices.find((d) => d.online) ?? devices[0] ?? null;
  }, [devices, nav]);

  const wallpaperKeyFor = (dev: UnifiedDevice) => {
    const saved = state.savedDevices.find((sd) => sd.id === dev.savedId);
    if (saved?.address && !saved.deviceId) return `addr:${saved.address.trim()}`;
    if (dev.deviceId) return `id:${dev.deviceId.trim()}`;
    return dev.directAddr ? `addr:${dev.directAddr.trim()}` : null;
  };
  const wallpaperKey = activeDevice ? wallpaperKeyFor(activeDevice) : null;
  const [wallpaper, setWallpaper] = useState<{ key: string; url: string } | null>(null);
  useEffect(() => {
    if (state.platform !== "windows" || !wallpaperKey) return;
    window.__rcsOnWallpaper = (key, jpeg) => {
      if (key === wallpaperKey) {
        setWallpaper(jpeg ? { key, url: `data:image/jpeg;base64,${jpeg}` } : null);
      }
    };
    sendNativeAction({ type: "getWallpaper", payload: { id: wallpaperKey } });
    return () => {
      window.__rcsOnWallpaper = undefined;
    };
  }, [state.platform, wallpaperKey, state.wallpaperRevision]);

  const connectUnified = (
    dev: UnifiedDevice,
    profileOverride?: StreamProfile
  ) => {
    sendNativeAction({
      type: "connect",
      payload: {
        deviceId: dev.deviceId ?? null,
        wallpaperKey: wallpaperKeyFor(dev),
        directAddr: dev.directAddr ?? null,
        token: dev.token || state.config.token,
        profile: profileOverride ?? dev.profile,
        forceRelay: state.config.forceRelay,
        name: dev.name,
      },
    });
  };

  const updateConfig = (patch: Partial<RcsAppState["config"]>) => {
    setState((prev) => ({ ...prev, config: { ...prev.config, ...patch } }));
    sendNativeAction({ type: "saveConfig", payload: patch });
  };

  const copyWithToast = (text: string, notice?: string) => {
    sendNativeAction({ type: "copyText", payload: { text, notice } });
    showToast(notice ?? `已复制: ${text}`);
  };

  const openAddModal = () => {
    setNewName("");
    setNewDeviceId("");
    setNewAddr("");
    setNewPlatform(state.platform === "windows" ? "macos" : "windows");
    setNewToken(state.config.token);
    setShowAddModal(true);
  };

  const submitAddDevice = () => {
    if (!newDeviceId.trim() && !newAddr.trim()) return;
    sendNativeAction({
      type: "addSavedDevice",
      payload: {
        name: newName.trim(),
        platform: newPlatform,
        deviceId: newDeviceId.trim() || null,
        address: newAddr.trim(),
        token: newToken || state.config.token,
        profile: "balanced",
      },
    });
    setShowAddModal(false);
  };

  const routeBadgeFor = (dev: UnifiedDevice) => {
    const relay = state.config.relayAddr.trim();
    if (dev.deviceId && relay) {
      if (state.config.forceRelay) {
        const hostOnly = relay.split(":")[0] || relay;
        return `公网加密中继 (${hostOnly})`;
      }
      return "公网 P2P 穿透 · 自动中继兜底";
    }
    return "局域网 / IP 直连";
  };

  const renderHeroCard = (dev: UnifiedDevice) => {
    const connecting = state.client.connecting;
    const preview = wallpaper?.key === wallpaperKey ? wallpaper.url : null;
    return (
      <div className="hero-card">
        <div
          className="hero-banner-wrap"
          onClick={() => {
            if (!connecting) connectUnified(dev);
          }}
        >
          <img
            src={preview || heroBannerUrl}
            alt={preview ? `${dev.name} 上次同步的壁纸` : "默认设备封面"}
            onError={() => setWallpaper(null)}
            className={`hero-banner-img ${dev.online ? "" : "offline"}`}
          />
          <div className="hero-scrim" />
          <div className="hero-route-badge">{routeBadgeFor(dev)}</div>
          <button
            type="button"
            className={`hero-cta ${connecting ? "connecting" : ""}`}
            disabled={connecting}
          >
            <Play size={14} fill="currentColor" />
            <span>
              {connecting
                ? "正在建立连接..."
                : dev.online
                  ? "立即远程控制"
                  : "尝试发起连接"}
            </span>
          </button>
        </div>

        <div className="hero-actions">
          <button
            type="button"
            className="hero-action-btn"
            disabled={connecting}
            onClick={() => connectUnified(dev, "gaming")}
          >
            <Gamepad2 size={15} />
            <span>游戏高刷</span>
          </button>
          <button
            type="button"
            className="hero-action-btn"
            disabled={connecting}
            onClick={() => connectUnified(dev, "office")}
          >
            <Monitor size={15} />
            <span>办公清晰</span>
          </button>
          <button
            type="button"
            className={`hero-action-btn ${state.config.forceRelay ? "highlight" : ""}`}
            onClick={() => {
              const next = !state.config.forceRelay;
              updateConfig({ forceRelay: next });
              showToast(
                next
                  ? "已切换为强制公网加密中继"
                  : "已切换为智能 P2P 优先 + 自动中继"
              );
            }}
          >
            <Globe size={15} />
            <span>{state.config.forceRelay ? "中继已强制" : "智能P2P"}</span>
          </button>
          <button
            type="button"
            className="hero-action-btn"
            onClick={() =>
              copyWithToast(dev.deviceId || dev.directAddr || dev.name)
            }
          >
            <Copy size={14} />
            <span>复制标识</span>
          </button>
        </div>
      </div>
    );
  };

  const renderDeviceDetail = (dev: UnifiedDevice) => {
    const meta = dev.deviceId
      ? `${platformName(dev.platform)} · 设备号 ${dev.deviceId}`
      : dev.directAddr
        ? `${platformName(dev.platform)} · ${dev.directAddr}`
        : platformName(dev.platform);

    return (
      <div className="content-limit">
        <div className="device-header">
          <div className="device-header-left">
            <span className={`status-pill ${dev.online ? "online" : "offline"}`}>
              {dev.online ? "在线" : "离线"}
            </span>
            <h1 className="device-title">{dev.name}</h1>
          </div>
          <div className="device-header-right">
            <span className="device-meta">{meta}</span>
            {dev.savedId && (
              <button
                type="button"
                className="btn-secondary sm"
                onClick={() => {
                  sendNativeAction({
                    type: "removeSavedDevice",
                    payload: { id: dev.savedId! },
                  });
                  setNav({ kind: "allDevices" });
                }}
              >
                移除
              </button>
            )}
          </div>
        </div>

        {renderHeroCard(dev)}

        {state.client.lastError && (
          <div className="status-banner error">
            <AlertTriangle size={14} />
            <span>连接失败: {state.client.lastError}</span>
          </div>
        )}
        {state.client.connected && (
          <div className="status-banner ok">
            <span className="dot online" />
            <span>
              正在串流: {state.client.hostName} [{state.client.routeLabel}]
              （窗口内按 F9 切换游戏指针锁定）
            </span>
          </div>
        )}

        <div className="section-label">快速启动</div>
        <div className="quick-grid">
          {showLocalDeviceInfo && state.host.supported && (
            <div className="card compact quick-host-card">
              <div>
                <div className="quick-host-title">本机被控服务</div>
                <div className="quick-host-id selectable">
                  设备号: {state.host.deviceId}
                </div>
                {state.host.running ? (
                  <div className="quick-host-sub ok">
                    运行中 · 端口 :{state.host.boundPort} · 已连入{" "}
                    {state.host.connectedClients} 台
                  </div>
                ) : state.permissions.required &&
                  (!state.permissions.screenRecording ||
                    !state.permissions.accessibility) ? (
                  <div className="quick-host-sub warn">
                    未开启 · 请确认已授权屏幕录制与辅助功能
                  </div>
                ) : (
                  <div className="quick-host-sub">
                    未开启 · 开启后手机/电脑可随时连本机
                  </div>
                )}
              </div>
              <button
                type="button"
                className={`btn-primary sm ${state.host.running ? "danger" : ""}`}
                onClick={() => sendNativeAction({ type: "toggleHost" })}
              >
                {state.host.running ? "停止" : "开启"}
              </button>
            </div>
          )}

          <button
            type="button"
            className="add-dashed-card"
            onClick={openAddModal}
          >
            <span className="add-dashed-circle">
              <Plus size={18} />
            </span>
            <span>添加设备</span>
          </button>
        </div>

        {showLocalDeviceInfo && state.host.lastError && (
          <div className="status-banner error">
            <AlertTriangle size={14} />
            <span>本机被控错误: {state.host.lastError}</span>
          </div>
        )}
      </div>
    );
  };

  const renderAllDevices = () => {
    const onlineCount = devices.filter((d) => d.online).length;
    return (
      <div className="content-limit">
        {/* Mobile featured hero preview card */}
        {activeDevice && (
          <div className="mobile-only" style={{ flexDirection: "column", marginBottom: 18 }}>
            <div className="device-header" style={{ marginBottom: 10 }}>
              <div className="device-header-left">
                <span
                  className={`status-pill ${activeDevice.online ? "online" : "offline"}`}
                >
                  {activeDevice.online ? "在线" : "离线"}
                </span>
                <h2 className="device-title" style={{ fontSize: 19 }}>
                  {activeDevice.name}
                </h2>
              </div>
            </div>
            {renderHeroCard(activeDevice)}
          </div>
        )}

        <div className="page-header">
          <h1 className="page-title">全部设备</h1>
          <button
            type="button"
            className="btn-primary sm"
            onClick={openAddModal}
          >
            <Plus size={15} />
            <span>添加设备</span>
          </button>
        </div>

        <p className="page-subtitle">
          当前公网服务器: {state.config.relayAddr || "未配置"} · 在线{" "}
          {onlineCount} 台 / 共 {devices.length} 台
        </p>

        {state.discoveryError && (
          <div className="warn-box">
            <AlertTriangle size={14} />
            <span>同步公网在线设备失败: {state.discoveryError}</span>
          </div>
        )}

        {devices.length === 0 ? (
          <div className="card empty-card">
            <Monitor size={32} color="#949ca9" />
            <div className="empty-card-title">暂无在线或已保存设备</div>
            <p className="empty-card-sub">
              在其他设备开启 RCS 被控端，或点击右上角「添加设备」手动保存。
            </p>
          </div>
        ) : (
          <div className="device-list">
            {devices.map((dev) => {
              const sub = dev.deviceId
                ? `设备号: ${dev.deviceId}`
                : dev.directAddr || "";
              const isSelectedMobile = activeDevice?.key === dev.key;
              return (
                <div
                  key={dev.key}
                  className={`device-row-card ${isSelectedMobile ? "selected-mobile" : ""}`}
                  onClick={() => setNav({ kind: "device", key: dev.key })}
                >
                  <span
                    className={`icon-badge lg ${dev.online ? "" : "offline"}`}
                  >
                    <PlatformIcon platform={dev.platform} size={18} />
                  </span>
                  <div className="device-row-info">
                    <div className="device-row-title-line">
                      <span className="device-row-name">{dev.name}</span>
                      <span
                        className={`status-pill compact ${dev.online ? "online" : "offline"}`}
                      >
                        {dev.online ? "在线" : "离线"}
                      </span>
                    </div>
                    <div className="device-row-sub">
                      {platformName(dev.platform)} · {sub}
                    </div>
                  </div>
                  <div className="device-row-actions">
                    <button
                      type="button"
                      className="btn-secondary sm desktop-only"
                      onClick={(e) => {
                        e.stopPropagation();
                        setNav({ kind: "device", key: dev.key });
                      }}
                    >
                      详情
                    </button>
                    <button
                      type="button"
                      className="btn-primary sm"
                      onClick={(e) => {
                        e.stopPropagation();
                        connectUnified(dev);
                      }}
                    >
                      远控
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>
    );
  };

  const renderAssist = () => (
    <div className="content-limit-sm stack-14">
      <div>
        <h1 className="page-title">远程协助</h1>
        <p className="page-subtitle" style={{ marginBottom: 0 }}>
          通过 9 位设备号跨公网直连或中继协助他人，无需 Tailscale
        </p>
      </div>

      {state.host.supported && (
        <div className="card">
          <div className="assist-id-top">
            <div>
              <div className="form-label">本机识别码（让别人连我）</div>
              <div className="assist-id-line">
                <span className="assist-id-value selectable">
                  {state.host.deviceId}
                </span>
                <button
                  type="button"
                  className="btn-secondary sm"
                  onClick={() =>
                    copyWithToast(state.host.deviceId, "已复制本机设备号")
                  }
                >
                  复制
                </button>
              </div>
              <div className="assist-meta">
                连接密码: {state.config.token}
                {state.host.localAddresses.length > 0
                  ? `  ·  ${state.host.localAddresses.slice(0, 2).join(" / ")}`
                  : `  ·  本地端口 :${state.config.hostPort}`}
              </div>
            </div>

            <button
              type="button"
              className={`btn-primary ${state.host.running ? "danger" : "success"}`}
              style={{ minWidth: 108, height: 40 }}
              onClick={() => sendNativeAction({ type: "toggleHost" })}
            >
              {state.host.running ? "停止被控" : "开启被控"}
            </button>
          </div>

          {!showLocalDeviceInfo && state.host.lastError && (
            <div className="status-banner error">
              <AlertTriangle size={14} />
              <span>本机被控错误: {state.host.lastError}</span>
            </div>
          )}

          {state.permissions.required && (
            <>
              <div className="divider" />
              <div className="perm-bar">
                <div className="perm-badges">
                  <span
                    className={`perm-item ${state.permissions.screenRecording ? "ok" : "warn"}`}
                  >
                    {state.permissions.screenRecording ? (
                      <CheckCircle2 size={14} />
                    ) : (
                      <AlertTriangle size={14} />
                    )}
                    <span>屏幕录制</span>
                  </span>
                  <span
                    className={`perm-item ${state.permissions.accessibility ? "ok" : "warn"}`}
                  >
                    {state.permissions.accessibility ? (
                      <CheckCircle2 size={14} />
                    ) : (
                      <AlertTriangle size={14} />
                    )}
                    <span>辅助功能</span>
                  </span>
                </div>

                <button
                  type="button"
                  className="btn-secondary sm"
                  onClick={() =>
                    sendNativeAction({
                      type:
                        state.permissions.screenRecording &&
                        state.permissions.accessibility
                          ? "refreshPermissions"
                          : "requestPermissions",
                    })
                  }
                >
                  {state.permissions.screenRecording &&
                  state.permissions.accessibility
                    ? "刷新权限"
                    : "请求权限"}
                </button>
              </div>
            </>
          )}
        </div>
      )}

      <div className="card">
        <h2 className="card-title">控制远程设备</h2>
        <div className="form-grid">
          <div className="form-row narrow-label">
            <span className="form-label">对方设备号:</span>
            <input
              className="text-input mono"
              placeholder="输入 9 位设备号，如 482-915-307"
              value={assistDeviceId}
              onChange={(e) => setAssistDeviceId(e.target.value)}
            />
          </div>
          <div className="form-row narrow-label">
            <span className="form-label">连接密码:</span>
            <input
              className="text-input"
              type="password"
              placeholder="默认使用共享密码"
              value={assistToken}
              onChange={(e) => setAssistToken(e.target.value)}
            />
          </div>
          <div className="form-row narrow-label">
            <span className="form-label">串流模式:</span>
            <div className="chip-group">
              {(
                [
                  ["office", "办公清晰"],
                  ["balanced", "均衡"],
                  ["gaming", "游戏高刷"],
                ] as [StreamProfile, string][]
              ).map(([val, label]) => (
                <button
                  key={val}
                  type="button"
                  className={`chip-btn ${assistProfile === val ? "active" : ""}`}
                  onClick={() => setAssistProfile(val)}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>

          <label className="check-row" style={{ marginTop: 2 }}>
            <input
              type="checkbox"
              checked={state.config.forceRelay}
              onChange={(e) => updateConfig({ forceRelay: e.target.checked })}
            />
            <span>强制走公网加密中继（跳过 P2P 打洞）</span>
          </label>

          <div style={{ marginTop: 4 }}>
            <button
              type="button"
              className="btn-primary"
              disabled={state.client.connecting || !assistDeviceId.trim()}
              onClick={() => {
                if (!state.config.relayAddr.trim()) {
                  showToast("请先在「设置」中填写公网服务器地址");
                  return;
                }
                sendNativeAction({
                  type: "connect",
                  payload: {
                    deviceId: assistDeviceId.trim(),
                    directAddr: null,
                    token: assistToken || state.config.token,
                    profile: assistProfile,
                    forceRelay: state.config.forceRelay,
                  },
                });
              }}
            >
              {state.client.connecting ? "正在连接..." : "立即发起远程协助"}
            </button>
          </div>
        </div>
      </div>

      <div className="card">
        <h2 className="card-title">局域网 / IP 直连</h2>
        <div style={{ display: "flex", gap: 10 }}>
          <input
            className="text-input mono"
            placeholder="输入 IP:端口，如 192.168.1.10:29500"
            value={directAddr}
            onChange={(e) => setDirectAddr(e.target.value)}
          />
          <button
            type="button"
            className="btn-primary sm"
            disabled={state.client.connecting || !directAddr.trim()}
            onClick={() =>
              sendNativeAction({
                type: "connect",
                payload: {
                  deviceId: null,
                  directAddr: directAddr.trim(),
                  token: assistToken || state.config.token,
                  profile: assistProfile,
                  forceRelay: false,
                },
              })
            }
          >
            直连
          </button>
        </div>
      </div>

      {state.client.lastError && (
        <div className="status-banner error">
          <AlertTriangle size={14} />
          <span>连接失败: {state.client.lastError}</span>
        </div>
      )}
    </div>
  );

  const renderFavorites = () => (
    <div className="content-limit">
      <div className="page-header">
        <h1 className="page-title">收藏设备</h1>
        <button
          type="button"
          className="btn-primary sm"
          onClick={openAddModal}
        >
          <Plus size={15} />
          <span>新增收藏</span>
        </button>
      </div>

      {state.savedDevices.length === 0 ? (
        <div className="card empty-card">
          <Star size={30} color="#949ca9" />
          <div className="empty-card-title">还没有收藏设备</div>
          <p className="empty-card-sub">
            点击右上角「新增收藏」，保存常用电脑的 9 位设备号或局域网 IP。
          </p>
        </div>
      ) : (
        <div className="device-list">
          {state.savedDevices.map((sd: SavedDevice) => {
            const sub =
              sd.deviceId && sd.address
                ? `设备号 ${sd.deviceId} · 直连 ${sd.address}`
                : sd.deviceId
                  ? `设备号 ${sd.deviceId}`
                  : `直连 ${sd.address}`;
            return (
              <div key={sd.id} className="device-row-card">
                <span className="icon-badge lg">
                  <PlatformIcon platform={sd.platform} size={17} />
                </span>
                <div className="device-row-info">
                  <div className="device-row-name">{sd.name}</div>
                  <div className="device-row-sub">{sub}</div>
                </div>
                <div className="device-row-actions">
                  <button
                    type="button"
                    className="btn-primary sm"
                    onClick={() =>
                      sendNativeAction({
                        type: "connect",
                        payload: {
                          deviceId: sd.deviceId ?? null,
                          directAddr: sd.address || null,
                          token: sd.token || state.config.token,
                          profile: sd.profile || "balanced",
                          forceRelay: state.config.forceRelay,
                          name: sd.name,
                        },
                      })
                    }
                  >
                    连接
                  </button>
                  <button
                    type="button"
                    className="btn-secondary sm"
                    onClick={() =>
                      sendNativeAction({
                        type: "removeSavedDevice",
                        payload: { id: sd.id },
                      })
                    }
                  >
                    删除
                  </button>
                </div>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );

  const renderSettings = () => (
    <div className="content-limit-sm stack-14">
      <h1 className="page-title">设置</h1>

      <div className="card">
        <h2 className="card-title">网络与公网穿透</h2>
        <div className="form-grid">
          <div className="form-row">
            <span className="form-label">公网信令/中继服务器:</span>
            <input
              className="text-input mono"
              placeholder="1.13.141.84:29600"
              value={state.config.relayAddr}
              onChange={(e) => updateConfig({ relayAddr: e.target.value })}
            />
          </div>
          <div className="form-row">
            <span className="form-label">共享连接密码 (Token):</span>
            <input
              className="text-input"
              value={state.config.token}
              onChange={(e) => updateConfig({ token: e.target.value })}
            />
          </div>
          <div className="form-row">
            <span className="form-label">本机客户端名称:</span>
            <input
              className="text-input"
              value={state.config.clientName}
              onChange={(e) => updateConfig({ clientName: e.target.value })}
            />
          </div>
          {state.host.supported && (
            <>
              <div className="form-row">
                <span className="form-label">本地 QUIC 端口 (UDP):</span>
                <input
                  className="text-input mono"
                  style={{ maxWidth: 140 }}
                  disabled={state.host.running}
                  value={hostPortDraft}
                  onChange={(e) => {
                    setHostPortDraft(e.target.value);
                    const p = Number(e.target.value.trim());
                    if (Number.isInteger(p) && p >= 1024 && p <= 65535) {
                      updateConfig({ hostPort: p });
                    }
                  }}
                />
              </div>
              {state.platform === "macos" && (
                <div className="form-row">
                  <span className="form-label">本机被控显示名称:</span>
                  <input
                    className="text-input"
                    disabled={state.host.running}
                    value={state.config.hostName}
                    onChange={(e) => updateConfig({ hostName: e.target.value })}
                  />
                </div>
              )}
            </>
          )}
        </div>
      </div>

      <div className="card">
        <h2 className="card-title">画质、音频与启动</h2>
        <div className="form-grid">
          {state.host.supported && (
            <>
              <div className="form-row">
                <span className="form-label">被控目标帧率:</span>
                <div className="chip-group">
                  {[30, 60, 90, 120].map((fps) => (
                    <button
                      key={fps}
                      type="button"
                      disabled={state.host.running}
                      className={`chip-btn ${state.config.hostFps === fps ? "active" : ""}`}
                      onClick={() => updateConfig({ hostFps: fps })}
                    >
                      {fps} FPS
                    </button>
                  ))}
                </div>
              </div>
              <div className="form-row">
                <span className="form-label">被控视频码率:</span>
                <div className="slider-row">
                  <input
                    type="range"
                    min={2000}
                    max={40000}
                    step={500}
                    disabled={state.host.running}
                    value={state.config.hostBitrateKbps}
                    onChange={(e) =>
                      updateConfig({ hostBitrateKbps: Number(e.target.value) })
                    }
                  />
                  <span className="slider-val">
                    {state.config.hostBitrateKbps.toLocaleString()} kbps
                  </span>
                </div>
              </div>
              <div className="form-row">
                <span className="form-label">被控音频采集:</span>
                <label className="check-row">
                  <input
                    type="checkbox"
                    disabled={state.host.running}
                    checked={state.config.hostAudio}
                    onChange={(e) =>
                      updateConfig({ hostAudio: e.target.checked })
                    }
                  />
                  <span>被控端采集系统声音</span>
                </label>
              </div>
            </>
          )}

          <div className="form-row">
            <span className="form-label">主控远程声音:</span>
            <label className="check-row">
              <input
                type="checkbox"
                checked={state.config.clientAudio}
                onChange={(e) =>
                  updateConfig({ clientAudio: e.target.checked })
                }
              />
              <span>主控端播放远程声音</span>
            </label>
          </div>

          {state.platform !== "windows" && (
            <div className="form-row">
              <span className="form-label">键盘映射:</span>
              <label className="check-row">
                <input
                  type="checkbox"
                  checked={state.config.swapCmdCtrl}
                  onChange={(e) =>
                    updateConfig({ swapCmdCtrl: e.target.checked })
                  }
                />
                <span>交换 Cmd ↔ Ctrl（控制 Windows 推荐）</span>
              </label>
            </div>
          )}

          {state.host.supported && (
            <div className="form-row">
              <span className="form-label">启动行为:</span>
              <label className="check-row">
                <input
                  type="checkbox"
                  checked={state.config.autoStartHost}
                  onChange={(e) =>
                    updateConfig({ autoStartHost: e.target.checked })
                  }
                />
                <span>打开 RCS 时自动开启本机被控</span>
              </label>
            </div>
          )}
        </div>
      </div>

      {state.permissions.required && (
        <div className="card">
          <div className="page-header" style={{ marginBottom: 10 }}>
            <h2 className="card-title" style={{ margin: 0 }}>
              macOS 被控系统权限
            </h2>
            <div style={{ display: "flex", gap: 8 }}>
              <button
                type="button"
                className="btn-secondary sm"
                onClick={() =>
                  sendNativeAction({ type: "refreshPermissions" })
                }
              >
                刷新状态
              </button>
              <button
                type="button"
                className="btn-primary sm"
                onClick={() =>
                  sendNativeAction({ type: "requestPermissions" })
                }
              >
                请求权限
              </button>
            </div>
          </div>
          <div className="perm-badges">
            <span
              className={`perm-item ${state.permissions.screenRecording ? "ok" : "warn"}`}
            >
              {state.permissions.screenRecording ? (
                <CheckCircle2 size={15} />
              ) : (
                <AlertTriangle size={15} />
              )}
              <span>
                屏幕录制：
                {state.permissions.screenRecording ? "已授权" : "未授权"}
              </span>
            </span>
            <span
              className={`perm-item ${state.permissions.accessibility ? "ok" : "warn"}`}
            >
              {state.permissions.accessibility ? (
                <CheckCircle2 size={15} />
              ) : (
                <AlertTriangle size={15} />
              )}
              <span>
                辅助功能（键鼠控制）：
                {state.permissions.accessibility ? "已授权" : "未授权"}
              </span>
            </span>
          </div>
        </div>
      )}

      <button
        type="button"
        className="card compact mobile-only"
        style={{
          alignItems: "center",
          justifyContent: "space-between",
          cursor: "pointer",
          width: "100%",
        }}
        onClick={() => setNav({ kind: "logs" })}
      >
        <span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
          <FileText size={16} />
          <span>查看运行日志 ({state.logs.length})</span>
        </span>
        <span style={{ color: "var(--text-muted)" }}>›</span>
      </button>
    </div>
  );

  const renderLogs = () => (
    <div className="logs-view">
      <div className="page-header">
        <h1 className="page-title">运行日志</h1>
        <button
          type="button"
          className="btn-secondary sm"
          onClick={() => sendNativeAction({ type: "clearLogs" })}
        >
          清空
        </button>
      </div>
      <div className="terminal-box selectable">
        {state.logs.length === 0 ? (
          <div style={{ color: "#6b7280" }}>暂无日志</div>
        ) : (
          state.logs.map((line, i) => <div key={i}>{line}</div>)
        )}
        <div ref={logsEndRef} />
      </div>
    </div>
  );

  const renderMainContent = () => {
    switch (nav.kind) {
      case "device": {
        const dev = devices.find((d) => d.key === nav.key);
        return dev ? renderDeviceDetail(dev) : renderAllDevices();
      }
      case "allDevices":
        return renderAllDevices();
      case "assist":
        return renderAssist();
      case "favorites":
        return renderFavorites();
      case "settings":
        return renderSettings();
      case "logs":
        return renderLogs();
    }
  };

  return (
    <div className="app-shell">
      {/* Top Bar */}
      {mobile ? (
        <MobileHome
          state={state}
          devices={devices}
          cacheKey={wallpaperKeyFor}
          connect={connectUnified}
          addDevice={openAddModal}
          settings={renderSettings}
          favorites={renderFavorites}
          logs={renderLogs}
          advanced={renderAssist}
        />
      ) : <>
      <header className="topbar">
        <div className="topbar-brand">
          <img src={brandLogoUrl} alt="RCS" className="brand-logo" />
          <span className="brand-title">RCS 远程</span>
        </div>

        <div className="topbar-actions">
          {showLocalDeviceInfo && state.host.supported && (
            <button
              type="button"
              className={`host-pill desktop-only ${state.host.running ? "running" : "stopped"}`}
              onClick={() => sendNativeAction({ type: "toggleHost" })}
            >
              <span
                className={`dot ${state.host.running ? "online" : "offline"}`}
              />
              <span>
                {state.host.running
                  ? "本机被控运行中（点击停止）"
                  : "开启本机被控"}
              </span>
            </button>
          )}

          <button
            type="button"
            className="topbar-btn"
            disabled={state.isRefreshing}
            onClick={() => {
              sendNativeAction({ type: "refreshPeers", silent: false });
              showToast("正在同步公网在线设备...");
            }}
          >
            <RefreshCw
              size={13}
              className={state.isRefreshing ? "spin" : ""}
            />
            <span>{state.isRefreshing ? "刷新中..." : "刷新"}</span>
          </button>

          <button
            type="button"
            className={`topbar-ghost-btn desktop-only ${nav.kind === "logs" ? "active" : ""}`}
            onClick={() => setNav({ kind: "logs" })}
          >
            日志
          </button>
        </div>
      </header>

      {/* Main Workspace */}
      <div className="app-body">
        {/* Desktop Sidebar */}
        <aside className="sidebar">
          <div className="sidebar-scroll">
            <button
              type="button"
              className="sidebar-section-header"
              onClick={() => setMyDevicesExpanded((v) => !v)}
            >
              <span className="sidebar-section-left">
                <Monitor size={14} color="#6b7280" />
                <span>我的设备</span>
              </span>
              {myDevicesExpanded ? (
                <ChevronUp size={14} color="#949ca9" />
              ) : (
                <ChevronDown size={14} color="#949ca9" />
              )}
            </button>

            {myDevicesExpanded && (
              <div className="sidebar-list">
                {devices.map((dev) => {
                  const selected =
                    nav.kind === "device" && nav.key === dev.key;
                  return (
                    <button
                      key={dev.key}
                      type="button"
                      className={`sidebar-row ${selected ? "selected" : ""}`}
                      onClick={() => setNav({ kind: "device", key: dev.key })}
                    >
                      <span className="sidebar-dot-slot">
                        {dev.online && <span className="dot online" />}
                      </span>
                      <span
                        className={`icon-badge ${dev.online ? "" : "offline"}`}
                      >
                        <PlatformIcon platform={dev.platform} size={11} />
                      </span>
                      <span className="sidebar-row-label">{dev.name}</span>
                    </button>
                  );
                })}

                <button
                  type="button"
                  className={`sidebar-row ${nav.kind === "allDevices" ? "selected" : ""}`}
                  onClick={() => setNav({ kind: "allDevices" })}
                >
                  <span className="sidebar-dot-slot" />
                  <span className="icon-badge">
                    <LayoutGrid size={11} />
                  </span>
                  <span className="sidebar-row-label">全部设备</span>
                </button>
              </div>
            )}

            <div className="sidebar-spacer" />

            <button
              type="button"
              className="sidebar-section-header"
              onClick={() => setAssistExpanded((v) => !v)}
            >
              <span className="sidebar-section-left">
                <Users size={14} color="#6b7280" />
                <span>远程协助</span>
              </span>
              {assistExpanded ? (
                <ChevronUp size={14} color="#949ca9" />
              ) : (
                <ChevronDown size={14} color="#949ca9" />
              )}
            </button>

            {assistExpanded && (
              <div className="sidebar-list">
                <button
                  type="button"
                  className={`sidebar-row ${nav.kind === "assist" ? "selected" : ""}`}
                  onClick={() => setNav({ kind: "assist" })}
                >
                  <span className="sidebar-dot-slot" />
                  <span className="icon-badge">
                    <Link2 size={11} />
                  </span>
                  <span className="sidebar-row-label">开始协助</span>
                </button>

                <button
                  type="button"
                  className={`sidebar-row ${nav.kind === "favorites" ? "selected" : ""}`}
                  onClick={() => setNav({ kind: "favorites" })}
                >
                  <span className="sidebar-dot-slot" />
                  <span className="icon-badge">
                    <Star size={11} />
                  </span>
                  <span className="sidebar-row-label">收藏设备</span>
                </button>
              </div>
            )}
          </div>

          <div className="sidebar-bottom">
            <button
              type="button"
              className={`sidebar-row ${nav.kind === "settings" ? "selected" : ""}`}
              onClick={() => setNav({ kind: "settings" })}
            >
              <span className="sidebar-dot-slot" />
              <Settings
                size={15}
                color={nav.kind === "settings" ? "#2563eb" : "#6b7280"}
              />
              <span className="sidebar-row-label">设置</span>
            </button>
          </div>
        </aside>

        {/* Central Content */}
        <main className="main-panel">{renderMainContent()}</main>
      </div>

      {/* Mobile Bottom Tab Bar */}
      <nav className="mobile-tabbar">
        <button
          type="button"
          className={`mobile-tab-btn ${nav.kind === "allDevices" || nav.kind === "device" ? "active" : ""}`}
          onClick={() => setNav({ kind: "allDevices" })}
        >
          <Monitor size={18} />
          <span>设备</span>
        </button>
        <button
          type="button"
          className={`mobile-tab-btn ${nav.kind === "assist" ? "active" : ""}`}
          onClick={() => setNav({ kind: "assist" })}
        >
          <Link2 size={18} />
          <span>协助</span>
        </button>
        <button
          type="button"
          className={`mobile-tab-btn ${nav.kind === "favorites" ? "active" : ""}`}
          onClick={() => setNav({ kind: "favorites" })}
        >
          <Star size={18} />
          <span>收藏</span>
        </button>
        <button
          type="button"
          className={`mobile-tab-btn ${nav.kind === "settings" || nav.kind === "logs" ? "active" : ""}`}
          onClick={() => setNav({ kind: "settings" })}
        >
          <Settings size={18} />
          <span>设置</span>
        </button>
      </nav>
      </>}

      {/* Add Device Modal */}
      {showAddModal && (
        <div
          className="modal-backdrop"
          onClick={() => setShowAddModal(false)}
        >
          <div className="modal-card" onClick={(e) => e.stopPropagation()}>
            <div className="modal-header">
              <h3 className="modal-title">添加设备</h3>
              <button
                type="button"
                className="modal-close"
                onClick={() => setShowAddModal(false)}
              >
                <X size={16} />
              </button>
            </div>

            <div className="modal-field">
              <label>设备名称</label>
              <input
                className="text-input"
                placeholder="例如 客厅电脑 / MacBook"
                value={newName}
                onChange={(e) => setNewName(e.target.value)}
              />
            </div>

            <div className="modal-field">
              <label>系统类型</label>
              <div className="chip-group">
                <button
                  type="button"
                  className={`chip-btn ${newPlatform === "windows" ? "active" : ""}`}
                  onClick={() => setNewPlatform("windows")}
                >
                  Windows
                </button>
                <button
                  type="button"
                  className={`chip-btn ${newPlatform === "macos" ? "active" : ""}`}
                  onClick={() => setNewPlatform("macos")}
                >
                  macOS
                </button>
              </div>
            </div>

            <div className="modal-field">
              <label>9位设备号（公网）</label>
              <input
                className="text-input mono"
                placeholder="可选，填了可脱离局域网连"
                value={newDeviceId}
                onChange={(e) => setNewDeviceId(e.target.value)}
              />
            </div>

            <div className="modal-field">
              <label>直连 IP:端口</label>
              <input
                className="text-input mono"
                placeholder="可选，如 192.168.1.10:29500"
                value={newAddr}
                onChange={(e) => setNewAddr(e.target.value)}
              />
            </div>

            <div className="modal-field">
              <label>连接密码</label>
              <input
                className="text-input"
                value={newToken}
                onChange={(e) => setNewToken(e.target.value)}
              />
            </div>

            <div className="modal-footer">
              <button
                type="button"
                className="btn-secondary"
                onClick={() => setShowAddModal(false)}
              >
                取消
              </button>
              <button
                type="button"
                className="btn-primary"
                disabled={!newDeviceId.trim() && !newAddr.trim()}
                onClick={submitAddDevice}
              >
                保存设备
              </button>
            </div>
          </div>
        </div>
      )}

      {toast && <div className="toast">{toast}</div>}
    </div>
  );
}
