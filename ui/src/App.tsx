import { HEIGHTS, ProfilePicker, PROFILES, ResolutionPicker } from "./DeviceOptions";
import { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  Copy,
  FileText,
  Laptop,
  LayoutGrid,
  Link2,
  Minus,
  Monitor,
  Plus,
  RefreshCw,
  Settings,
  Smartphone,
  Star,
  Tablet,
  Trash2,
  X,
  Zap,
} from "lucide-react";
import brandLogoUrl from "./assets/icon_64.png";
import { MobileHome } from "./MobileHome";
import { DEFAULT_STATE, sendNativeAction } from "./bridge";
import { Licenses } from "./Licenses";
import { Wallpaper, paletteFor } from "./Wallpaper";
import { DeviceBrowser } from "./DeviceBrowser";
import { explain } from "./explain";
import { ConnectDialog, type Attempt, type ConnectPayload } from "./ConnectDialog";
import { DeviceTools, toolTabs, type ToolTab } from "./DeviceTools";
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


function readPreferences(): Record<string, StreamProfile> {
  try {
    const result = JSON.parse(localStorage.getItem("rcs.profiles") ?? "{}");
    return result && typeof result === "object" ? result : {};
  } catch { return {}; }
}

function readHeights(): Record<string, number> {
  try {
    const result = JSON.parse(localStorage.getItem("rcs.heights") ?? "{}");
    return result && typeof result === "object" ? result : {};
  } catch { return {}; }
}

const preferenceKey = (dev: UnifiedDevice) =>
  dev.savedId ? "saved:" + dev.savedId : "id:" + dev.deviceId;

/** 9 位设备号按 3-3-3 分组，输入时自动补横线 */
function formatDeviceId(raw: string): string {
  const digits = raw.replace(/\D/g, "").slice(0, 9);
  return digits.replace(/(\d{3})(?=\d)/g, "$1-");
}

/** 壁纸种子：优先用设备号，保证在线/收藏两种来源看到同一张 */
function seedOf(dev: {
  deviceId?: string | null;
  directAddr?: string | null;
  name: string;
}): string {
  return dev.deviceId || dev.directAddr || dev.name;
}

function DeviceTile({
  seed,
  platform,
  online,
}: {
  seed: string;
  platform: string;
  online: boolean;
}) {
  return (
    <span
      className={`device-tile ${online ? "" : "offline"}`}
      style={online ? { background: paletteFor(seed).base } : undefined}
    >
      <PlatformIcon platform={platform} size={14} />
    </span>
  );
}

function Brand() {
  return (
    <div className="brand">
      <img src={brandLogoUrl} alt="" className="brand-logo" draggable={false} />
      <span>RCS 远程</span>
    </div>
  );
}

function WindowTitleBar() {
  return (
    <header className="window-titlebar">
      <div
        className="window-drag"
        onMouseDown={(event) => {
          if (event.button !== 0) return;
          event.preventDefault();
          sendNativeAction({ type: "dragWindow" });
        }}
      >
        <Brand />
      </div>
      <button type="button" aria-label="最小化" title="最小化"
        onClick={() => sendNativeAction({ type: "minimizeWindow" })}>
        <Minus size={16} strokeWidth={1.5} />
      </button>
      <button type="button" className="window-close" aria-label="关闭窗口" title="关闭"
        onClick={() => sendNativeAction({ type: "closeWindow" })}>
        <X size={16} strokeWidth={1.5} />
      </button>
    </header>
  );
}

export function App() {
  const [state, setState] = useState<RcsAppState>(DEFAULT_STATE);
  const mobile = state.platform === "ios";
  const windows = state.platform === "windows";
  const [nav, setNav] = useState<NavView>({ kind: "allDevices" });
  const [showAddModal, setShowAddModal] = useState(false);
  const [tools, setTools] = useState<{ device: UnifiedDevice; tab: ToolTab; minimized: boolean }>();
  const [toast, setToast] = useState<string | null>(null);
  const toastTimer = useRef<number | null>(null);
  const [preferences, setPreferences] = useState(readPreferences);
  const chooseProfile = (dev: UnifiedDevice, profile: StreamProfile) => {
    const updated = { ...preferences, [preferenceKey(dev)]: profile };
    setPreferences(updated);
    try { localStorage.setItem("rcs.profiles", JSON.stringify(updated)); }
    catch { showToast("画质选择仅在本次使用期间有效"); }
  };

  const [heights, setHeights] = useState(readHeights);
  const chooseHeight = (dev: UnifiedDevice, height: number) => {
    const updated = { ...heights, [preferenceKey(dev)]: height };
    setHeights(updated);
    try { localStorage.setItem("rcs.heights", JSON.stringify(updated)); }
    catch { showToast("画面清晰度选择仅在本次使用期间有效"); }
  };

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

  const localHostIps = useMemo(() => {
    const ips = new Set<string>(["127.0.0.1", "localhost", "::1", "0.0.0.0"]);
    for (const entry of state.host.localAddresses) {
      const m = entry.match(/(\d{1,3}(?:\.\d{1,3}){3})/);
      if (m) ips.add(m[1]);
    }
    return ips;
  }, [state.host.localAddresses]);

  const isLocalTarget = (
    deviceId?: string | null,
    directAddr?: string | null
  ): boolean => {
    if (!state.host.supported) return false;
    const myId = state.host.deviceId.trim().toLowerCase();
    if (deviceId && myId && deviceId.trim().toLowerCase() === myId) {
      return true;
    }
    if (directAddr) {
      const raw = directAddr.trim().toLowerCase();
      if (raw) {
        let hostPart = raw;
        let portPart: number | null = null;
        if (raw.startsWith("[")) {
          const end = raw.indexOf("]");
          if (end > 1) {
            hostPart = raw.slice(1, end);
            const rest = raw.slice(end + 1);
            if (rest.startsWith(":")) {
              const p = Number(rest.slice(1));
              if (Number.isFinite(p)) portPart = p;
            }
          }
        } else {
          const idx = raw.lastIndexOf(":");
          if (idx > 0) {
            hostPart = raw.slice(0, idx);
            const p = Number(raw.slice(idx + 1));
            if (Number.isFinite(p)) portPart = p;
          }
        }
        if (
          hostPart === "127.0.0.1" ||
          hostPart === "localhost" ||
          hostPart === "::1" ||
          hostPart === "0.0.0.0"
        ) {
          return true;
        }
        const myPort = state.host.boundPort || state.config.hostPort;
        // 不同局域网里的设备可能和本机 IP 相同，所以有设备号时只认设备号。
        if (
          !deviceId?.trim() &&
          localHostIps.has(hostPart) &&
          (portPart === null || portPart === myPort)
        ) {
          return true;
        }
      }
    }
    return false;
  };

  const devices: UnifiedDevice[] = useMemo(() => {
    const list: UnifiedDevice[] = [];
    const matchedSaved = new Set<string>();

    // 控制自己只会得到无限套娃的画面，所以列表里不放本机。
    const savedDevices = state.savedDevices.filter(
      (sd) => !isLocalTarget(sd.deviceId, sd.address)
    );

    for (const peer of state.onlinePeers) {
      if (isLocalTarget(peer.deviceId)) continue;
      const saved = savedDevices.find((sd) => sd.deviceId === peer.deviceId) ??
        savedDevices.find((sd) => !sd.deviceId && !matchedSaved.has(sd.id) &&
          sd.name.toLowerCase() === peer.name.toLowerCase());
      if (saved) matchedSaved.add(saved.id);

      list.push({
        key: saved ? `saved:${saved.id}` : `online:${peer.deviceId}`,
        name: peer.name,
        platform: peer.platform,
        online: true,
        deviceId: peer.deviceId,
        directAddr:
          saved && saved.address ? saved.address : peer.lanAddrs[0] ?? null,
        token: saved?.token || state.config.token,
        profile: saved?.profile || "balanced",
        savedId: saved?.id ?? null,
      });
    }

    for (const sd of savedDevices) {
      if (matchedSaved.has(sd.id)) continue;
      list.push({
        key: `saved:${sd.id}`,
        name: sd.name,
        platform: sd.platform,
        online: false,
        deviceId: sd.deviceId ?? null,
        directAddr: sd.address || null,
        token: sd.token || state.config.token,
        profile: sd.profile || "balanced",
        savedId: sd.id,
      });
    }

    return list.map(dev => {
      const choice = preferences[preferenceKey(dev)];
      const height = heights[preferenceKey(dev)];
      return {
        ...dev,
        profile: PROFILES.some(p => p.value === choice) ? choice : dev.profile,
        maxHeight: HEIGHTS.some(h => h.value === height) ? height : 0,
      };
    });
  }, [preferences, heights, state.onlinePeers, state.savedDevices, state.host, state.config.token, state.config.hostPort]);

  useEffect(() => {
    if (!mobile && nav.kind === "device" && !devices.some(d => d.key === nav.key)) {
      setNav({ kind: "allDevices" });
    }
  }, [devices, nav, mobile]);

  useEffect(() => {
    if (nav.kind === "logs") {
      logsEndRef.current?.scrollIntoView({ behavior: "auto" });
    }
  }, [nav.kind, state.logs.length]);

  const activeDevice =
    nav.kind === "device" ? devices.find((d) => d.key === nav.key) : undefined;

  const wallpaperKeyFor = (dev: UnifiedDevice) => {
    const saved = state.savedDevices.find((sd) => sd.id === dev.savedId);
    if (saved?.address && !saved.deviceId) return `addr:${saved.address.trim()}`;
    if (dev.deviceId) return `id:${dev.deviceId.trim()}`;
    return dev.directAddr ? `addr:${dev.directAddr.trim()}` : null;
  };
  const wallpaperKey = activeDevice ? wallpaperKeyFor(activeDevice) : null;
  const [previews, setPreviews] = useState<Record<string, string>>({});
  const previewKeys = JSON.stringify(mobile ? [] :
    wallpaperKey ? [wallpaperKey] : nav.kind === "allDevices" ?
      devices.slice(0, 30).map(wallpaperKeyFor).filter(Boolean) : []);
  useEffect(() => {
    const keys: string[] = JSON.parse(previewKeys);
    if (!keys.length) return;
    window.__rcsOnWallpaper = (key, jpeg) => {
      if (keys.includes(key)) setPreviews(old => ({
        ...old, [key]: jpeg ? "data:image/jpeg;base64," + jpeg : "",
      }));
    };
    for (const id of keys) sendNativeAction({ type: "getWallpaper", payload: { id } });
    return () => { window.__rcsOnWallpaper = undefined; };
  }, [previewKeys, state.wallpaperRevision]);

  const cover = (dev: UnifiedDevice) => {
    const key = wallpaperKeyFor(dev) ?? "";
    return previews[key] ? <img className="wallpaper" src={previews[key]} alt=""
      onError={() => setPreviews(old => ({ ...old, [key]: "" }))} />
      : <Wallpaper seed={seedOf(dev)} platform={dev.platform} />;
  };

  const [attempt, setAttempt] = useState<Attempt | null>(null);

  const startConnect = (payload: ConnectPayload) => {
    if (isLocalTarget(payload.deviceId, payload.directAddr)) {
      showToast("不能远程控制本机（会造成无限镜像）");
      return;
    }
    const relay = state.config.relayAddr.trim();
    if (!relay && !payload.directAddr) {
      showToast("请先在「设置」中填写中继服务器地址");
      return;
    }
    setAttempt({
      payload,
      title: payload.name || payload.deviceId || payload.directAddr || "远程设备",
      route: !payload.deviceId || !relay
        ? "局域网 / IP 直连"
        : payload.forceRelay ? "公网中继" : "优先 P2P，失败走中继",
      staleError: state.client.lastError,
      staleAttempt: state.client.attempt,
      started: false,
    });
    sendNativeAction({ type: "connect", payload });
  };

  useEffect(() => {
    if (!attempt) return;
    const { connecting, connected, lastError } = state.client;
    const responded = connecting || state.client.attempt !== attempt.staleAttempt ||
      (!!lastError && lastError !== attempt.staleError);
    if (!attempt.started && responded) {
      setAttempt({ ...attempt, started: true });
    } else if (attempt.started && !connecting && (connected || !lastError)) {
      setAttempt(null);
    }
  }, [state.client, attempt]);

  // Also clears the last error, so it cannot show up on another page.
  const cancelConnect = () => {
    setAttempt(null);
    sendNativeAction({ type: "cancelConnect" });
  };

  const connectUnified = (
    dev: UnifiedDevice,
    profileOverride?: StreamProfile
  ) => {
    startConnect({
      deviceId: dev.deviceId ?? null,
      wallpaperKey: wallpaperKeyFor(dev),
      directAddr: dev.directAddr ?? null,
      token: dev.token || state.config.token,
      profile: profileOverride ?? dev.profile,
      maxHeight: dev.maxHeight ?? 0,
      forceRelay: state.config.forceRelay,
      name: dev.name,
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

  const setForceRelay = (next: boolean) => {
    updateConfig({ forceRelay: next });
    showToast(next ? "已强制走公网加密中继" : "已改为优先 P2P，失败自动中继");
  };

  const refreshPeers = () => {
    sendNativeAction({ type: "refreshPeers", silent: false });
    showToast("正在同步公网在线设备...");
  };

  const renderConnectionError = () => {
    const { lastError, errorKind } = state.client;
    if (!lastError) return null;
    const { title, hint } = explain(lastError, errorKind);
    return (
      <div className="status-banner error" role="alert" title={lastError}>
        <AlertTriangle size={14} />
        <span><strong>{title}</strong>　{hint}</span>
      </div>
    );
  };

  const renderDeviceDetail = (dev: UnifiedDevice) => {
    const connecting = state.client.connecting;
    const ident = dev.deviceId || dev.directAddr || dev.name;

    return (
      <div className="device-view">
        <button className="device-return" onClick={() => setNav({ kind: "allDevices" })}>
          <LayoutGrid size={15} /> 全部设备
        </button>
        <section className={`hero ${dev.online ? "" : "offline"}`}>
          {cover(dev)}
          <span className="hero-status">
            <span className={`dot ${dev.online ? "online" : "offline"}`} />
            {dev.online ? "在线" : "离线"}
          </span>
          <div className="hero-foot">
            <div className="hero-text">
              <h1 className="hero-name">{dev.name}</h1>
              <div className="hero-meta selectable">
                {platformName(dev.platform)}
                {ident !== dev.name && ` · ${ident}`}
              </div>
            </div>
            <button
              type="button"
              className="btn-bolt"
              disabled={connecting}
              onClick={() => connectUnified(dev)}
            >
              <Zap size={17} fill="currentColor" strokeWidth={1.5} />
              <span>
                {connecting
                  ? "正在连接..."
                  : dev.online
                    ? "远程控制"
                    : "尝试连接"}
              </span>
            </button>
          </div>
        </section>

        <div className="tool-launchers">
          {toolTabs.map(({ key, title, Icon }) => (
            <button
              key={key}
              type="button"
              onClick={() => {
                if (tools && tools.device.key !== dev.key) {
                  showToast(`请先关闭「${tools.device.name}」的工具连接`);
                  return;
                }
                setTools({ device: tools?.device ?? dev, tab: key, minimized: false });
              }}
            >
              <Icon size={16} />{title}
            </button>
          ))}
        </div>

        {renderConnectionError()}
        {state.client.connected && (
          <div className="status-banner ok">
            <span className="dot online" />
            <span>
              正在串流: {state.client.hostName} [{state.client.routeLabel}]
              （F8 打开快捷菜单，F9 切换指针锁定）
            </span>
          </div>
        )}

        <ProfilePicker device={dev} select={chooseProfile} busy={connecting} />
        <ResolutionPicker device={dev} select={chooseHeight} busy={connecting} />

        <div className="device-strip">
          <span className="strip-route">{routeBadgeFor(dev)}</span>
          {dev.deviceId && state.config.relayAddr.trim() && <label className="check-row">
            <input
              type="checkbox"
              checked={state.config.forceRelay}
              onChange={(e) => setForceRelay(e.target.checked)}
            />
            <span>强制中继</span>
          </label>}
          <button
            type="button"
            className="icon-btn"
            title="复制设备标识"
            aria-label="复制设备标识"
            onClick={() => copyWithToast(ident)}
          >
            <Copy size={15} />
          </button>
          {dev.savedId && (
            <button
              type="button"
              className="icon-btn danger"
              title="从收藏中移除"
              aria-label="从收藏中移除"
              onClick={() => {
                sendNativeAction({
                  type: "removeSavedDevice",
                  payload: { id: dev.savedId! },
                });
                setNav({ kind: "allDevices" });
              }}
            >
              <Trash2 size={15} />
            </button>
          )}
        </div>
      </div>
    );
  };

  const renderDeviceCard = (dev: UnifiedDevice) => (
    <div
      key={dev.key}
      className={`device-card ${dev.online ? "" : "offline"}`}
    >
      <button
        type="button"
        className="device-card-open"
        onClick={() => setNav({ kind: "device", key: dev.key })}
      >
        <span className="device-card-screen">
          {cover(dev)}
          <span className="cover-tag"><PlatformIcon platform={dev.platform} size={13} />
            {PROFILES.find(p => p.value === dev.profile)?.label}</span>
        </span>
        <span className="device-card-name">
          <span className={`dot ${dev.online ? "online" : "offline"}`} />
          <span className="ellipsis">{dev.name}</span>
        </span>
        <span className="device-card-sub ellipsis">
          <span className="card-platform">{platformName(dev.platform)} · </span>
          {dev.deviceId || dev.directAddr || platformName(dev.platform)}
        </span>
      </button>
      <button
        type="button"
        className="device-card-connect"
        title={`连接 ${dev.name}`}
        aria-label={`连接 ${dev.name}`}
        disabled={state.client.connecting}
        onClick={() => connectUnified(dev)}
      >
        <Zap size={16} fill="currentColor" strokeWidth={1.5} />
      </button>
    </div>
  );

  const renderAllDevices = () => {
    const onlineCount = devices.filter((d) => d.online).length;
    return (
      <div>
        <div className="page-header">
          <div>
            <h1 className="page-title">全部设备</h1>
            <p className="page-subtitle">
              {onlineCount} 台在线，共 {devices.length} 台
            </p>
          </div>
          <div className="header-actions">
            <button
              type="button"
              className="btn-secondary"
              disabled={state.isRefreshing}
              onClick={refreshPeers}
            >
              <RefreshCw size={15} className={state.isRefreshing ? "spin" : ""} />
              <span>刷新</span>
            </button>
            <button type="button" className="btn-primary" onClick={openAddModal}>
              <Plus size={15} />
              <span>添加设备</span>
            </button>
          </div>
        </div>

        {state.discoveryError && (
          <div className="warn-box" title={state.discoveryError}>
            <AlertTriangle size={14} />
            <span>连不上中继服务器，暂时无法确认设备是否在线。请检查网络，以及设置里的中继地址。</span>
          </div>
        )}
        {renderConnectionError()}

        {devices.length === 0 ? (
          <div className="card empty-card">
            <Monitor size={30} />
            <div className="empty-card-title">还没有设备</div>
            <p className="empty-card-sub">
              在另一台电脑上打开 RCS 并开启被控，它会自动出现在这里。
            </p>
          </div>
        ) : (
          <DeviceBrowser devices={devices} renderCard={renderDeviceCard} />
        )}
      </div>
    );
  };

  const assistReady = assistDeviceId.replace(/\D/g, "").length === 9;
  const recentDevices = (state.recentKeys ?? [])
    .map((key) => devices.find((d) => wallpaperKeyFor(d) === key))
    .filter((d): d is UnifiedDevice => Boolean(d))
    .slice(0, 4);

  const renderAssist = () => (
    <div className="stack-14">
      <div>
        <h1 className="page-title">远程协助</h1>
        <p className="page-subtitle" style={{ marginBottom: 0 }}>
          用 9 位设备号跨公网连接，不需要额外组网
        </p>
      </div>

      <div className="card">
        <h2 className="card-title">控制远程设备</h2>
        <form
          className="form-grid"
          onSubmit={(e) => {
            e.preventDefault();
            if (state.client.connecting || !assistReady) return;
            if (!state.config.relayAddr.trim()) {
              showToast("请先在「设置」中填写公网服务器地址");
              return;
            }
            startConnect({
              deviceId: assistDeviceId,
              directAddr: null,
              token: assistToken || state.config.token,
              profile: assistProfile,
              forceRelay: state.config.forceRelay,
            });
          }}
        >
          <div className="form-row narrow-label">
            <span className="form-label">对方设备号</span>
            <input
              className="text-input mono id-input"
              inputMode="numeric"
              aria-label="对方设备号"
              placeholder="000-000-000"
              value={assistDeviceId}
              onChange={(e) => setAssistDeviceId(formatDeviceId(e.target.value))}
            />
          </div>
          <div className="form-row narrow-label">
            <span className="form-label">连接密码</span>
            <input
              className="text-input"
              type="password"
              placeholder="默认使用共享密码"
              value={assistToken}
              onChange={(e) => setAssistToken(e.target.value)}
            />
          </div>
          <div className="form-row narrow-label">
            <span className="form-label">串流模式</span>
            <div className="chip-group">
              {PROFILES.map(({ value, label }) => (
                <button
                  key={value}
                  type="button"
                  className={`chip-btn ${assistProfile === value ? "active" : ""}`}
                  onClick={() => setAssistProfile(value)}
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
              type="submit"
              className="btn-bolt"
              disabled={state.client.connecting || !assistReady}
            >
              {state.client.connecting ? "正在连接..." : "开始协助"}
            </button>
          </div>
        </form>

        {recentDevices.length > 0 && (
          <div className="recent-row">
            <span className="form-label">最近连接</span>
            {recentDevices.map((dev) => (
              <button
                key={dev.key}
                type="button"
                className="recent-chip"
                disabled={state.client.connecting}
                onClick={() => connectUnified(dev)}
              >
                <span className={`dot ${dev.online ? "online" : "offline"}`} />
                <span className="ellipsis">{dev.name}</span>
              </button>
            ))}
          </div>
        )}
      </div>

      {state.host.supported && (
        <div className="card">
          <div className="assist-id-top">
            <div>
              <div className="form-label">本机设备号</div>
              <div className="assist-id-line">
                <span className="assist-id-value selectable">
                  {state.host.deviceId.split("-").map((part, i) => (
                    <span key={i} className="id-group">
                      {i > 0 && <span className="id-sep">-</span>}
                      {part}
                    </span>
                  ))}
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
              className={state.host.running ? "btn-secondary" : "btn-primary"}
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
            className="btn-primary"
            disabled={state.client.connecting || !directAddr.trim()}
            onClick={() =>
              startConnect({
                deviceId: null,
                directAddr: directAddr.trim(),
                token: assistToken || state.config.token,
                profile: assistProfile,
                forceRelay: false,
              })
            }
          >
            直连
          </button>
        </div>
      </div>

      {renderConnectionError()}
    </div>
  );

  const renderFavorites = () => (
    <div>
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
          <Star size={30} />
          <div className="empty-card-title">还没有收藏设备</div>
          <p className="empty-card-sub">
            把常用电脑的设备号或局域网 IP 存下来，下次一键连接。
          </p>
        </div>
      ) : (
        <div className="device-list">
          {state.savedDevices.map((sd: SavedDevice) => {
            const selfSaved = isLocalTarget(sd.deviceId, sd.address);
            const sub =
              sd.deviceId && sd.address
                ? `设备号 ${sd.deviceId} · 直连 ${sd.address}`
                : sd.deviceId
                  ? `设备号 ${sd.deviceId}`
                  : `直连 ${sd.address}`;
            return (
              <div key={sd.id} className="device-row-card">
                <span className="device-row-thumb">
                  <Wallpaper
                    seed={seedOf({ ...sd, directAddr: sd.address })}
                    platform={sd.platform}
                  />
                </span>
                <div className="device-row-info">
                  <div className="device-row-name">{sd.name}</div>
                  <div className="device-row-sub">{sub}</div>
                </div>
                <div className="device-row-actions">
                  <button
                    type="button"
                    className="btn-primary sm"
                    disabled={state.client.connecting || selfSaved}
                    onClick={() =>
                      startConnect({
                        deviceId: sd.deviceId ?? null,
                        directAddr: sd.address || null,
                        token: sd.token || state.config.token,
                        profile: preferences["saved:" + sd.id] ?? sd.profile ?? "balanced",
                        forceRelay: state.config.forceRelay,
                        name: sd.name,
                      })
                    }
                  >
                    {selfSaved ? "本机" : "连接"}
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
    <div className="stack-14">
      <h1 className="page-title">设置</h1>

      <div className="card">
        <h2 className="card-title">网络与公网穿透</h2>
        <div className="form-grid">
          <div className="form-row">
            <span className="form-label">公网信令/中继服务器</span>
            <input
              className="text-input mono"
              placeholder="1.13.141.84:29600"
              value={state.config.relayAddr}
              onChange={(e) => updateConfig({ relayAddr: e.target.value })}
            />
            {state.platform === "macos" && (
              <label className="check-row">
                <input type="checkbox" checked={state.config.relayAddr.endsWith("@en0")}
                  disabled={!state.config.relayAddr.trim() || state.host.running}
                  onChange={e => updateConfig({
                    relayAddr: state.config.relayAddr.trim().split("@")[0] + (e.target.checked ? "@en0" : "")
                  })} />
                <span>指定 en0 网卡{state.host.running ? "（先停止被控）" : "（仅用于 RCS）"}</span>
              </label>
            )}
          </div>
          <div className="form-row">
            <span className="form-label">中继密码</span>
            <input
              className="text-input"
              value={state.config.relayToken}
              disabled={state.host.running}
              onChange={(e) => updateConfig({ relayToken: e.target.value })}
            />
          </div>
          <div className="form-row">
            <span className="form-label">连接密码（所有设备填同一个，不会发给中继）</span>
            <input
              className="text-input"
              value={state.config.token}
              disabled={state.host.running}
              onChange={(e) => updateConfig({ token: e.target.value })}
            />
            {(state.host.running || state.config.token === "dev-secret") && <small>
              {state.config.token === "dev-secret" && "默认密码是公开的，请换掉它。"}
              {state.host.running && "修改密码前请先停止被控。"}
            </small>}
          </div>
          <div className="form-row">
            <span className="form-label">本机客户端名称</span>
            <input
              className="text-input"
              value={state.config.clientName}
              onChange={(e) => updateConfig({ clientName: e.target.value })}
            />
          </div>
          {state.host.supported && (
            <>
              <div className="form-row">
                <span className="form-label">本地 QUIC 端口 (UDP)</span>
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
              <div className="form-row">
                <span className="form-label">允许远程工具</span>
                <label className="tools-switch">
                  <input type="checkbox" checked={state.config.allowTools}
                    onChange={(e) => updateConfig({ allowTools: e.target.checked })} />
                  知道连接密码的设备可以传输文件、使用终端和端口映射。关闭会立即断开。
                </label>
              </div>
              {state.platform === "macos" && (
                <div className="form-row">
                  <span className="form-label">本机被控显示名称</span>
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
                <span className="form-label">被控目标帧率</span>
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
                <span className="form-label">被控视频码率</span>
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
                <span className="form-label">被控音频采集</span>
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
            <span className="form-label">主控远程声音</span>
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
              <span className="form-label">键盘映射</span>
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
              <span className="form-label">启动行为</span>
              {state.config.launchAtLogin !== undefined && (
                <label className="check-row">
                  <input
                    type="checkbox"
                    checked={state.config.launchAtLogin}
                    onChange={(e) =>
                      updateConfig({ launchAtLogin: e.target.checked })
                    }
                  />
                  <span>开机登录后自动启动 RCS（在后台运行）</span>
                </label>
              )}
              <small>
                “允许控制本机”会记住上次的状态，下次打开 RCS 时自动恢复。关闭窗口后 RCS 会留在{state.platform === "macos" ? "菜单栏" : "托盘"}
                继续运行，要退出请点那里的图标。
              </small>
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

      <Licenses />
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
          <div className="terminal-empty">暂无日志</div>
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

  const permissionMissing =
    state.permissions.required &&
    (!state.permissions.screenRecording || !state.permissions.accessibility);

  const navRow = (
    kind: "allDevices" | "assist" | "favorites" | "settings" | "logs",
    label: string,
    Icon: typeof Monitor
  ) => (
    <button
      type="button"
      className={`sidebar-row ${nav.kind === kind ? "selected" : ""}`}
      onClick={() => setNav({ kind })}
    >
      <Icon size={16} />
      <span className="ellipsis">{label}</span>
    </button>
  );

  return (
    <div className={windows ? "app-shell windows" : "app-shell"}>
      {mobile ? (
        <MobileHome
          state={state}
          devices={devices}
          cacheKey={wallpaperKeyFor}
          attempt={attempt}
          connect={connectUnified}
          startConnect={startConnect}
          cancelConnect={cancelConnect}
          chooseProfile={chooseProfile}
          chooseHeight={chooseHeight}
          updateConfig={updateConfig}
          copy={copyWithToast}
          logs={renderLogs}
        />
      ) : <>
      {windows ? <WindowTitleBar /> : (
        <header className="topbar">
          <Brand />
          <button
            type="button"
            className="icon-btn"
            aria-label="刷新设备"
            disabled={state.isRefreshing}
            onClick={refreshPeers}
          >
            <RefreshCw size={17} className={state.isRefreshing ? "spin" : ""} />
          </button>
        </header>
      )}

      <div className="app-body">
        <aside className="sidebar">
          {!windows && <Brand />}

          <nav className="sidebar-nav">
            {navRow("allDevices", "全部设备", LayoutGrid)}
            {navRow("assist", "远程协助", Link2)}
            {navRow("favorites", "收藏设备", Star)}
          </nav>

          <div className="sidebar-heading">
            <span>我的设备</span>
            <button
              type="button"
              className="icon-btn"
              title="刷新"
              aria-label="刷新设备"
              disabled={state.isRefreshing}
              onClick={refreshPeers}
            >
              <RefreshCw
                size={14}
                className={state.isRefreshing ? "spin" : ""}
              />
            </button>
            <button
              type="button"
              className="icon-btn"
              title="添加设备"
              aria-label="添加设备"
              onClick={openAddModal}
            >
              <Plus size={16} />
            </button>
          </div>

          <div className="sidebar-devices">
            {devices.length === 0 && (
              <div className="sidebar-empty">暂无设备</div>
            )}
            {[true, false].map(online => {
              const rows = devices.filter(dev => dev.online === online);
              return rows.length > 0 && <details className="side-group" key={String(online)} open>
                <summary>{online ? "在线" : "离线"} · {rows.length}</summary>
                {rows.map((dev) => (
              <button
                key={dev.key}
                type="button"
                className={`sidebar-row ${nav.kind === "device" && nav.key === dev.key ? "selected" : ""}`}
                onClick={() => setNav({ kind: "device", key: dev.key })}
              >
                <DeviceTile
                  seed={seedOf(dev)}
                  platform={dev.platform}
                  online={dev.online}
                />
                <span className="ellipsis grow">{dev.name}</span>
                {dev.online && <span className="dot online" />}
              </button>
                ))}
              </details>;
            })}
          </div>

          {showLocalDeviceInfo && state.host.supported && (
            <div className={`host-panel ${state.host.running ? "on" : ""}`}>
              <div className="host-panel-top">
                <span>允许控制本机</span>
                <button
                  type="button"
                  role="switch"
                  aria-checked={state.host.running}
                  aria-label="允许控制本机"
                  className="switch"
                  onClick={() => sendNativeAction({ type: "toggleHost" })}
                />
              </div>
              <button
                type="button"
                className="host-panel-id"
                title="复制本机设备号"
                onClick={() =>
                  copyWithToast(state.host.deviceId, "已复制本机设备号")
                }
              >
                {state.host.deviceId}
                <Copy size={13} />
              </button>
              {state.host.lastError ? (
                <div className="host-panel-sub error" title={state.host.lastError}>
                  {state.host.lastError}
                </div>
              ) : permissionMissing ? (
                <button
                  type="button"
                  className="host-panel-sub warn"
                  onClick={() => setNav({ kind: "assist" })}
                >
                  缺少系统权限，去处理
                </button>
              ) : (
                <div className="host-panel-sub">
                  {state.host.running
                    ? `已连入 ${state.host.connectedClients} 台`
                    : "开启后其他设备可连接本机"}
                </div>
              )}
            </div>
          )}

          {state.config.allowTools && state.host.running && state.host.toolConnections > 0 && (
            <button
              type="button"
              className="btn-secondary sm"
              title="关闭远程工具并断开所有工具连接"
              onClick={() => updateConfig({ allowTools: false })}
            >
              远程工具 {state.host.toolConnections} · 关闭
            </button>
          )}
          <div className="sidebar-foot">
            {navRow("settings", "设置", Settings)}
            {navRow("logs", "日志", FileText)}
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

      {tools && <DeviceTools {...tools} config={state.config}
        change={(tab, minimized) => setTools({ ...tools, tab, minimized })}
        close={() => setTools(undefined)} />}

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

      {!mobile && attempt && (
        <ConnectDialog
          attempt={attempt}
          client={state.client}
          onClose={() => setAttempt(null)}
          onRetry={startConnect}
        />
      )}

      {toast && <div className="toast">{toast}</div>}
    </div>
  );
}
