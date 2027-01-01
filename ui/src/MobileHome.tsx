import { useEffect, useRef, useState, type ReactNode, type TouchEvent } from "react";
import {
  ChevronLeft, ChevronRight, Copy, FolderSync, Laptop, Link2, Monitor, MonitorSmartphone, Pencil, Plus,
  RefreshCw, Search, Settings, Star, Trash2, X,
} from "lucide-react";
import { sendNativeAction } from "./bridge";
import type { RcsAppState, RcsConfig, StreamProfile, UnifiedDevice } from "./types";
import type { Attempt, ConnectPayload } from "./ConnectDialog";
import { matchesDevice, ProfilePicker, ResolutionPicker } from "./DeviceOptions";
import { explain } from "./explain";
import { ConnectSheet } from "./MobileConnect";
import { DeviceForm, type FormStart } from "./MobileDeviceForm";
import { MobileFileTransfer } from "./MobileFileTransfer";
import { MobileSettings } from "./MobileSettings";
import "./mobile.css";

interface Props {
  state: RcsAppState;
  devices: UnifiedDevice[];
  cacheKey: (device: UnifiedDevice) => string | null;
  attempt: Attempt | null;
  connect: (device: UnifiedDevice) => void;
  startConnect: (payload: ConnectPayload) => void;
  cancelConnect: () => void;
  chooseProfile: (device: UnifiedDevice, profile: StreamProfile) => void;
  chooseHeight: (device: UnifiedDevice, height: number) => void;
  updateConfig: (patch: Partial<RcsConfig>) => void;
  copy: (text: string) => void;
  logs: () => ReactNode;
}

type Status = "online" | "offline" | "unknown" | "checking";
const STATUS: Record<Status, string> = {
  online: "在线", offline: "未上线", unknown: "状态未知", checking: "正在检测",
};
const isMac = (d: UnifiedDevice) => /mac|darwin/i.test(d.platform);
const systemName = (d: UnifiedDevice) => isMac(d) ? "macOS" : /win/i.test(d.platform) ? "Windows" : d.platform;

/** The relay only knows devices by ID, and only while it can be reached. */
function statusOf(dev: UnifiedDevice, state: RcsAppState): Status {
  if (state.discoveryError || !state.config.relayAddr.trim()) return "unknown";
  if (dev.online) return "online";
  if (!dev.deviceId) return "unknown";
  return state.hasPeerList ? "offline" : "checking";
}

function useWide() {
  const query = "(min-width: 760px)";
  const [wide, setWide] = useState(() => matchMedia(query).matches);
  useEffect(() => {
    const list = matchMedia(query);
    const update = () => setWide(list.matches);
    list.addEventListener("change", update);
    return () => list.removeEventListener("change", update);
  }, []);
  return wide;
}

/** Scrolling page that refreshes when pulled down from the top. */
function PullPage({ busy, refresh, children }: { busy: boolean; refresh: () => void; children: ReactNode }) {
  const page = useRef<HTMLElement>(null);
  const start = useRef<number | null>(null);
  const [pull, setPull] = useState(0);
  const move = (e: TouchEvent) => {
    if (start.current === null) return;
    if ((page.current?.scrollTop ?? 0) > 0) { start.current = null; setPull(0); return; }
    setPull(Math.min(90, Math.max(0, (e.touches[0].clientY - start.current) / 2)));
  };
  const end = () => {
    if (pull > 55 && !busy) refresh();
    start.current = null;
    setPull(0);
  };
  return <main className="m-page" ref={page} onTouchMove={move} onTouchEnd={end} onTouchCancel={end}
    onTouchStart={e => { start.current = page.current?.scrollTop === 0 ? e.touches[0].clientY : null; }}>
    {pull > 8 && <div className="m-pull" style={{ height: pull }}>{pull > 55 ? "松开刷新" : "下拉刷新"}</div>}
    {children}
  </main>;
}

export function MobileHome(props: Props) {
  const { state, cacheKey, attempt } = props;
  const wide = useWide();
  const [tab, setTab] = useState<"devices" | "settings">("devices");
  const [logs, setLogs] = useState(false);
  const [selected, setSelected] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<"all" | "online" | "saved">("all");
  const [form, setForm] = useState<FormStart | null>(null);
  const [removing, setRemoving] = useState(false);
  const [fileDevice, setFileDevice] = useState<UnifiedDevice | null>(null);
  const [previews, setPreviews] = useState<Record<string, string>>({});

  const recent = state.recentKeys ?? [];
  const known = new Set(props.devices.map(cacheKey));
  // Devices that were connected once but are neither saved nor online now.
  const past: UnifiedDevice[] = recent.filter(key => !known.has(key)).slice(0, 5).map(key => {
    const value = key.slice(key.indexOf(":") + 1);
    const id = key.startsWith("id:");
    return {
      key: "recent:" + key, name: value, platform: "", online: false,
      deviceId: id ? value : null, directAddr: id ? null : value,
      token: state.config.token, profile: "balanced",
    };
  });
  const rank = (dev: UnifiedDevice) => {
    const index = recent.indexOf(cacheKey(dev) ?? "");
    return index < 0 ? recent.length : index;
  };
  const devices = [...props.devices].sort((a, b) => rank(a) - rank(b));
  const all = [...devices, ...past];
  const keys = JSON.stringify(all.map(cacheKey).filter(Boolean));

  useEffect(() => {
    window.__rcsOnWallpaper = (key, jpeg) => {
      if (jpeg) setPreviews(old => ({ ...old, [key]: "data:image/jpeg;base64," + jpeg }));
    };
    for (const id of JSON.parse(keys) as string[]) {
      sendNativeAction({ type: "getWallpaper", payload: { id } });
    }
    return () => { window.__rcsOnWallpaper = undefined; };
  }, [keys, state.wallpaperRevision]);

  const current = all.find(dev => cacheKey(dev) === selected);
  const refresh = () => sendNativeAction({ type: "refreshPeers", silent: false });
  const open = (dev: UnifiedDevice | null) => {
    setSelected(dev && cacheKey(dev));
    setRemoving(false);
  };
  const savedOf = (dev: UnifiedDevice) => state.savedDevices.find(s => s.id === dev.savedId);
  const connectSheet = attempt && <ConnectSheet attempt={attempt} client={state.client}
    cancel={props.cancelConnect} retry={props.startConnect}
    openSettings={() => { props.cancelConnect(); setTab("settings"); }} />;

  const badge = (dev: UnifiedDevice) => {
    const status = statusOf(dev, state);
    return <span className={"m-badge " + status}>{STATUS[status]}</span>;
  };
  const picture = (dev: UnifiedDevice) => {
    const url = previews[cacheKey(dev) ?? ""];
    return <span className="m-picture">
      {url ? <img src={url} alt="" /> : isMac(dev) ? <Laptop /> : <Monitor />}
    </span>;
  };

  const row = (dev: UnifiedDevice) => {
    const address = dev.deviceId || dev.directAddr;
    return <li key={dev.key} className={wide && current?.key === dev.key ? "selected" : undefined}>
      <button className="m-row" onClick={() => open(dev)}>
        {picture(dev)}
        <span className="m-row-text">
          <strong>{dev.name}{dev.savedId && <Star aria-label="已收藏" />}</strong>
          <span>{badge(dev)}{address !== dev.name && <span className="m-address">{address}</span>}</span>
        </span>
      </button>
      <button className="m-go" aria-label={"连接 " + dev.name} onClick={() => props.connect(dev)}>连接</button>
    </li>;
  };
  const section = (title: string, rows: UnifiedDevice[]) => rows.length > 0 && <section key={title}>
    <h3>{title}<span>{rows.length}</span></h3>
    <ul className="m-list">{rows.map(row)}</ul>
  </section>;

  function deviceList() {
    const found = devices.filter(dev => matchesDevice(dev, query) &&
      (filter === "all" || (filter === "saved" ? !!dev.savedId : statusOf(dev, state) === "online")));
    const online = found.filter(dev => statusOf(dev, state) === "online");
    const others = found.filter(dev => statusOf(dev, state) !== "online");
    const pastFound = filter === "all" ? past.filter(dev => matchesDevice(dev, query)) : [];
    const { lastError, errorKind } = state.client;
    const lost = lastError ? explain(lastError, errorKind) : null;
    const last = devices.find(dev => cacheKey(dev) === recent[0]);
    return <PullPage busy={state.isRefreshing} refresh={refresh}>
      <header className="m-heading">
        <h1>设备</h1>
        <button className="m-icon" aria-label="刷新" disabled={state.isRefreshing} onClick={refresh}>
          <RefreshCw className={state.isRefreshing ? "spinning" : undefined} />
        </button>
        <button className="m-icon" aria-label="添加设备" onClick={() => setForm({})}><Plus /></button>
      </header>

      {!attempt && lost && <div className="m-notice" role="alert">
        <div><strong>{lost.title}</strong><p>{lost.hint}</p></div>
        {last && <button className="m-go" onClick={() => props.connect(last)}>重新连接</button>}
        <button className="m-icon" aria-label="关闭提示" onClick={props.cancelConnect}><X /></button>
      </div>}
      {state.discoveryError && <div className="m-notice">
        <div><strong>连不上中继服务器</strong><p>暂时无法确认设备是否在线，仍可尝试连接。</p>
          <details><summary>技术详情</summary><code className="selectable">{state.discoveryError}</code></details></div>
        <button className="m-go" disabled={state.isRefreshing} onClick={refresh}>重试</button>
      </div>}

      {all.length > 3 && <>
        <label className="m-search"><Search />
          <input type="search" aria-label="搜索设备" placeholder="搜索名称、设备号或 IP" value={query}
            autoCorrect="off" autoCapitalize="off" onChange={e => setQuery(e.target.value)} />
        </label>
        <div className="m-segments" role="group" aria-label="筛选">
          {([["all", "全部"], ["online", "在线"], ["saved", "收藏"]] as const).map(([key, label]) =>
            <button key={key} aria-pressed={filter === key} onClick={() => setFilter(key)}>{label}</button>)}
        </div>
      </>}

      {section("在线", online)}
      {section(online.length ? "其他" : "我的设备", others)}
      {section("最近连接", pastFound)}

      {!all.length && <div className="m-empty">
        <MonitorSmartphone />
        <h2>{state.isRefreshing || (!state.hasPeerList && !state.discoveryError) ? "正在查找设备" : "还没有设备"}</h2>
        <p>在电脑上打开 RCS 并开启「允许控制本机」，它会自动出现在这里。</p>
        <button className="m-primary" onClick={() => setForm({})}>手动添加设备</button>
      </div>}
      {!!all.length && !found.length && !pastFound.length && <div className="m-empty">
        <Search /><h2>没有符合条件的设备</h2>
        <button className="m-secondary" onClick={() => { setQuery(""); setFilter("all"); }}>清除筛选</button>
      </div>}
    </PullPage>;
  }

  function detail(dev: UnifiedDevice) {
    const saved = savedOf(dev);
    const time = state.recentTimes?.[cacheKey(dev) ?? ""];
    const route = !dev.deviceId ? "IP 直连" : state.config.forceRelay ? "始终走中继" : "优先直连，失败走中继";
    const status = statusOf(dev, state);
    const fact = (label: string, value: string, copy = false) => <div>
      <dt>{label}</dt><dd className="selectable">{value}</dd>
      {copy && <button className="m-icon" aria-label={"复制" + label} onClick={() => props.copy(value)}><Copy /></button>}
    </div>;
    return <main className="m-page">
      {!wide && <button className="m-back" onClick={() => open(null)}><ChevronLeft />设备</button>}
      <div className="m-device">
        {picture(dev)}
        <div><h1>{dev.name}</h1>{badge(dev)}</div>
      </div>
      <button className="m-primary" onClick={() => props.connect(dev)}>开始远控</button>
      <button className="m-secondary" onClick={() => setFileDevice(dev)}><FolderSync />传文件</button>
      {status !== "online" && <p className="m-note">
        {status === "offline" ? "这台设备没有连上中继，可能关机或没有开启被控。仍可尝试连接。"
          : status === "checking" ? "正在向中继查询这台设备。"
            : "无法确认是否在线，可以直接尝试连接。"}
      </p>}
      {dev.deviceId && dev.directAddr && <button className="m-secondary"
        onClick={() => props.connect({ ...dev, deviceId: null })}><Link2 />改用 IP 直连</button>}
      <div className="m-quality"><ProfilePicker device={dev} select={props.chooseProfile} busy={false} /></div>
      <div className="m-quality"><ResolutionPicker device={dev} select={props.chooseHeight} busy={false} /></div>
      <h3>设备信息</h3>
      <dl className="m-list m-facts">
        {systemName(dev) && fact("系统", systemName(dev))}
        {dev.deviceId && fact("设备号", dev.deviceId, true)}
        {dev.directAddr && fact("IP 地址", dev.directAddr, true)}
        {fact("连接方式", route)}
        {time && fact("上次连接", new Date(time * 1000).toLocaleString("zh-CN", { dateStyle: "medium", timeStyle: "short" }))}
      </dl>
      <h3>管理</h3>
      <div className="m-list">
        {saved ? <>
          <button className="m-link" onClick={() => setForm(saved)}><Pencil /><span>编辑</span><ChevronRight /></button>
          <button className="m-link danger" onClick={() => {
            if (!removing) return setRemoving(true);
            sendNativeAction({ type: "removeSavedDevice", payload: { id: saved.id } });
            open(null);
          }}><Trash2 /><span>{removing ? "再点一次确认取消收藏" : "取消收藏"}</span></button>
        </> : <button className="m-link" onClick={() => setForm({
          name: dev.name, platform: isMac(dev) ? "macos" : "windows", deviceId: dev.deviceId,
          address: dev.directAddr ?? "", profile: dev.profile,
        })}><Star /><span>收藏</span><ChevronRight /></button>}
      </div>
    </main>;
  }

  const sub = !!fileDevice || logs || (tab === "devices" && !wide && !!current);
  let body: ReactNode;
  if (fileDevice) body = <MobileFileTransfer
    device={fileDevice}
    config={state.config}
    wide={wide}
    onClose={() => setFileDevice(null)}
    onOpenSettings={() => { setFileDevice(null); setTab("settings"); }}
  />;
  else if (logs) body = <main className="m-page">
    <button className="m-back" onClick={() => setLogs(false)}><ChevronLeft />设置</button>{props.logs()}
  </main>;
  else if (tab === "settings") body = <main className="m-page">
    <MobileSettings state={state} update={props.updateConfig} openLogs={() => setLogs(true)} />
  </main>;
  else if (wide) body = <div className="m-split">
    {deviceList()}
    {current ? detail(current) : <div className="m-empty"><Monitor /><p>选择一台设备查看详情</p></div>}
  </div>;
  else body = current ? detail(current) : deviceList();

  return <div className="phone">
    {body}
    {!sub && <nav className="m-tabs">
      {([["devices", "设备", MonitorSmartphone], ["settings", "设置", Settings]] as const).map(([key, label, Icon]) =>
        <button key={key} aria-current={tab === key ? "page" : undefined} onClick={() => setTab(key)}>
          <Icon />{label}
        </button>)}
    </nav>}
    {form && <DeviceForm start={form} token={state.config.token} onClose={() => setForm(null)}
      connect={payload => props.startConnect({ ...payload, forceRelay: state.config.forceRelay })} />}
    {connectSheet}
  </div>;
}
