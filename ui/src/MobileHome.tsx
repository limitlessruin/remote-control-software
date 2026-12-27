import { useEffect, useState, type ReactNode } from "react";
import {
  Search, Apple, ChevronDown, ChevronLeft, ChevronRight, ChevronUp, FileText, History,
  LayoutGrid, Link2, MonitorSmartphone, Plus, RefreshCw, Settings, Star, UserRound,
} from "lucide-react";
import { sendNativeAction } from "./bridge";
import type { RcsAppState, StreamProfile, UnifiedDevice } from "./types";
import { matchesDevice, ProfilePicker } from "./DeviceOptions";
import "./mobile.css";

interface Props {
  state: RcsAppState;
  devices: UnifiedDevice[];
  cacheKey: (device: UnifiedDevice) => string | null;
  connect: (device: UnifiedDevice, profile?: StreamProfile) => void;
  chooseProfile: (device: UnifiedDevice, profile: StreamProfile) => void;
  addDevice: () => void;
  settings: () => ReactNode;
  favorites: () => ReactNode;
  logs: () => ReactNode;
  advanced: () => ReactNode;
}

const tabs = [
  ["devices", "我的设备", MonitorSmartphone],
  ["assist", "远程协助", Link2],
  ["me", "我的", UserRound],
] as const;
type Tab = typeof tabs[number][0];
type Page = "recent" | "favorites" | "settings" | "logs" | "advanced" | "detail";

export function MobileHome(props: Props) {
  const { state, devices, cacheKey, connect } = props;
  const [tab, setTab] = useState<Tab>("devices");
  const [page, setPage] = useState<Page | null>(null);
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState("全部设备");
  const [menu, setMenu] = useState(false);
  const [collapsed, setCollapsed] = useState({ online: false, offline: false });
  const [selected, setSelected] = useState("");
  const [target, setTarget] = useState("");
  const [code, setCode] = useState("");
  const [previews, setPreviews] = useState<Record<string, string>>({});
  const keys = JSON.stringify(devices.map(cacheKey).filter(Boolean));

  useEffect(() => {
    window.__rcsOnWallpaper = (key, jpeg) => {
      if (jpeg) setPreviews(old => ({ ...old, [key]: "data:image/jpeg;base64," + jpeg }));
    };
    for (const id of JSON.parse(keys) as string[]) {
      sendNativeAction({ type: "getWallpaper", payload: { id } });
    }
    return () => { window.__rcsOnWallpaper = undefined; };
  }, [keys, state.wallpaperRevision]);

  const current = devices.find(device => cacheKey(device) === selected);
  const busy = state.client.connecting;
  const preview = (dev: UnifiedDevice) => {
    const url = previews[cacheKey(dev) ?? ""];
    const mac = /mac|darwin/i.test(dev.platform);
    return <span className={mac ? "phone-cover mac" : "phone-cover"}>
      {url && <img src={url} alt="" />}
      {dev.online && <span className="phone-live">在线</span>}
    </span>;
  };

  function group(online: boolean) {
    const name = online ? "在线设备" : "离线设备";
    const key = online ? "online" : "offline";
    const rows = devices.filter(dev => dev.online === online && matchesDevice(dev, query));
    if (filter !== "全部设备" && filter !== name) return null;
    if (!rows.length) return null;
    return <section className="phone-group">
      <button className="phone-group-title" aria-expanded={!collapsed[key]}
        onClick={() => setCollapsed({ ...collapsed, [key]: !collapsed[key] })}>
        {name} {rows.length} {collapsed[key] ? <ChevronDown /> : <ChevronUp />}
      </button>
      {!collapsed[key] && rows.map(dev => (
        <button className={"phone-row " + key} key={dev.key}
          onClick={() => { setSelected(cacheKey(dev) ?? ""); setPage("detail"); }}>
          {preview(dev)}
          <span className="phone-name">{dev.name}
            <span className="phone-system" aria-label={dev.platform}>
              {/mac|darwin/i.test(dev.platform) ? <Apple fill="white" /> : <LayoutGrid fill="white" />}
            </span>
          </span>
          <ChevronRight />
        </button>
      ))}
    </section>;
  }

  function deviceList() {
    return <>
      <header className="phone-heading">
        <h1>可控设备</h1>
        <button className="phone-filter" aria-expanded={menu} onClick={() => setMenu(!menu)}>
          <MonitorSmartphone size={15} />{filter}
        </button>
        {menu && <div className="phone-menu">
          {["全部设备", "在线设备", "离线设备"].map(label =>
            <button key={label} onClick={() => { setFilter(label); setMenu(false); }}>{label}</button>
          )}
          <button onClick={() => { setMenu(false); props.addDevice(); }}><Plus />添加设备</button>
          <button onClick={() => {
            setMenu(false);
            sendNativeAction({ type: "refreshPeers", silent: false });
          }}><RefreshCw />刷新</button>
        </div>}
      </header>
      {!!devices.length && <label className="search-box phone-search">
        <Search size={16} /><input aria-label="搜索设备" type="search" placeholder="搜索名称、设备号或 IP"
          value={query} onChange={e => setQuery(e.target.value)} />
      </label>}
      {!!devices.length && !devices.some(d => matchesDevice(d, query) &&
        (filter === "全部设备" || filter === (d.online ? "在线设备" : "离线设备"))) &&
        <p>没有符合条件的设备</p>}
      {group(true)}{group(false)}
      {!devices.length && <div className="phone-box">
        <p>{state.isRefreshing ? "正在查找设备…" : "暂无可控设备"}</p>
        <button className="phone-primary" onClick={props.addDevice}>添加设备</button>
      </div>}
      {state.discoveryError && <p className="phone-error">{state.discoveryError}</p>}
    </>;
  }

  const digits = target.replace(/\D/g, "");
  const deviceId = digits.replace(/^(\d{3})(\d{3})(\d{3})$/, "$1-$2-$3");
  function assist() {
    return <>
      <h1>开始协助</h1>
      <form className="phone-box phone-assist" onSubmit={event => {
        event.preventDefault();
        if (digits.length !== 9 || busy) return;
        sendNativeAction({ type: "connect", payload: {
          deviceId, directAddr: null, token: code || state.config.token,
          profile: "balanced", forceRelay: state.config.forceRelay,
        } });
      }}>
        <h2>远控伙伴设备</h2>
        <p>通过其他设备的【设备 ID】及【设备验证码】启动远程控制</p>
        <label>伙伴的设备 ID
          <input inputMode="numeric" placeholder="请输入设备 ID" value={target}
            onChange={e => {
              setTarget(e.target.value.replace(/\D/g, "").slice(0, 9));
              setCode("");
            }} />
        </label>
        {digits.length === 9 && <label>设备验证码
          <input type="password" placeholder="留空使用已设置的连接密码" value={code}
            onChange={e => setCode(e.target.value)} />
        </label>}
        <button className="phone-primary" disabled={busy || digits.length !== 9}>
          {busy ? "正在连接…" : "开始远控"}
        </button>
        <div className="phone-links">
          <button type="button" onClick={() => setPage("recent")}>最近连接</button>
          <button type="button" onClick={() => setPage("favorites")}>收藏设备</button>
        </div>
      </form>
    </>;
  }

  function profile() {
    const rows = [
      ["favorites", "收藏设备", Star], ["recent", "最近连接", History],
      ["advanced", "IP 直连与高级协助", Link2], ["logs", "运行日志", FileText],
      ["settings", "设置", Settings],
    ] as const;
    return <>
      <button className="phone-user" onClick={() => setPage("settings")}>
        <span><UserRound fill="white" /></span>
        <strong>{state.config.clientName || "RCS"}<small>我的设备信息 <ChevronRight /></small></strong>
      </button>
      <div className="phone-gold">
        <div>设备管理<small>已收藏 {state.savedDevices.length} 台设备</small></div>
        <button onClick={props.addDevice}><Plus size={15} />添加</button>
      </div>
      <div className="phone-options">
        {rows.map(([key, label, Icon]) => <button key={key} onClick={() => setPage(key)}>
          <Icon /><span>{label}<ChevronRight /></span>
        </button>)}
      </div>
    </>;
  }

  function content() {
    if (page === "detail") {
      if (!current) return <p>设备已离线</p>;
      return <div className="phone-box">
        {preview(current)}
        <h2>{current.name}</h2>
        <p>{current.deviceId || current.directAddr}</p>
        <ProfilePicker device={current} select={props.chooseProfile} busy={busy} />
        <button className="phone-primary" disabled={busy} onClick={() => connect(current)}>
          {busy ? "正在连接…" : "开始远控"}
        </button>
      </div>;
    }
    if (page === "recent") {
      const recent = state.recentKeys ?? [];
      return <>
        <h1>最近连接</h1>
        {!recent.length && <p>暂无连接记录</p>}
        <div className="phone-options">{recent.map(key => {
          const dev = devices.find(d => cacheKey(d) === key);
          const id = key.slice(key.indexOf(":") + 1);
          return <button key={key} disabled={busy} onClick={() => {
            if (dev) connect(dev);
            else if (key.startsWith("id:")) {
              setTarget(id.replace(/\D/g, ""));
              setCode("");
              setPage(null);
              setTab("assist");
            } else sendNativeAction({ type: "connect", payload: {
              directAddr: id, deviceId: null, token: state.config.token,
              profile: "balanced", forceRelay: false,
            } });
          }}><History /><span>{dev?.name || id}<ChevronRight /></span></button>;
        })}</div>
      </>;
    }
    if (page) return props[page]();
    if (tab === "devices") return deviceList();
    return tab === "assist" ? assist() : profile();
  }

  return <div className="phone">
    <main key={page ?? tab} className="phone-scroll">
      {page && <button className="phone-back" onClick={() => setPage(null)}><ChevronLeft />返回</button>}
      {content()}
      {state.client.lastError && page !== "advanced" &&
        <p className="phone-error">{state.client.lastError}</p>}
    </main>
    <nav className="phone-tabs">
      {tabs.map(([key, label, Icon]) => <button key={key} aria-current={tab === key ? "page" : undefined}
        onClick={() => { setPage(null); setMenu(false); setTab(key); }}>
        <Icon />{label}
      </button>)}
    </nav>
  </div>;
}
