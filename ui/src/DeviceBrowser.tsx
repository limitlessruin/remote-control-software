import { matchesDevice } from "./DeviceOptions";
import { useState, type ReactNode } from "react";
import { ChevronDown, LayoutGrid, List, Search } from "lucide-react";
import type { UnifiedDevice } from "./types";

type Filter = "all" | "online" | "offline";


/** 设备列表：搜索、状态筛选、按在线/离线分组 */
export function DeviceBrowser({
  devices,
  renderCard,
}: {
  devices: UnifiedDevice[];
  renderCard: (device: UnifiedDevice) => ReactNode;
}) {
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<Filter>("all");

  const [compact, setCompact] = useState(() => {
    try { return localStorage.getItem("rcs.layout") === "list"; } catch { return false; }
  });
  const [collapsed, setCollapsed] = useState({ online: false, offline: false });
  const matched = devices.filter(d => matchesDevice(d, query));
  const online = matched.filter((d) => d.online);
  const offline = matched.filter((d) => !d.online);
  const groups = [
    { id: "online" as const, title: "在线", rows: online },
    { id: "offline" as const, title: "离线", rows: offline },
  ].filter((g) => (filter === "all" || filter === g.id) && g.rows.length > 0);

  return (
    <>
      <div className="browser-bar">
        <label className="search-box">
          <Search size={15} />
          <input
            type="search"
            placeholder="搜索名称、设备号或 IP"
            aria-label="搜索设备"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        </label>
        <div className="chip-group">
          {(
            [
              ["all", "全部", matched.length],
              ["online", "在线", online.length],
              ["offline", "离线", offline.length],
            ] as const
          ).map(([id, label, count]) => (
            <button
              key={id}
              type="button"
              className={`chip-btn ${filter === id ? "active" : ""}`}
              aria-pressed={filter === id}
              onClick={() => setFilter(id)}
            >
              {label} {count}
            </button>
          ))}
        </div>
        <div className="layout-switch">
          {([["卡片", LayoutGrid], ["列表", List]] as const).map(([label, Icon]) => (
            <button key={label} aria-label={label + "视图"} title={label + "视图"}
              aria-pressed={compact === (label === "列表")} onClick={() => {
                setCompact(label === "列表");
                try { localStorage.setItem("rcs.layout", label === "列表" ? "list" : "grid"); }
                catch { /* Memory-only mode in restricted WebViews. */ }
              }}><Icon size={16} /></button>
          ))}
        </div>
      </div>

      {groups.length === 0 ? (
        <p className="browser-empty">没有符合条件的设备</p>
      ) : (
        groups.map((g) => (
          <section key={g.id} className="device-group">
            <h2 className="group-title">
              <button aria-expanded={!collapsed[g.id]}
                onClick={() => setCollapsed({ ...collapsed, [g.id]: !collapsed[g.id] })}>
                <ChevronDown size={15} /> {g.title}设备 <span>{g.rows.length}</span>
              </button>
            </h2>
            {!collapsed[g.id] && <div className={compact ? "device-grid rows" : "device-grid"}>
              {g.rows.map(renderCard)}
            </div>}
          </section>
        ))
      )}
    </>
  );
}
