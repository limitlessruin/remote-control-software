import { useState, type ReactNode } from "react";
import { Search } from "lucide-react";
import type { UnifiedDevice } from "./types";

type Filter = "all" | "online" | "offline";

const squash = (s: string) => s.toLowerCase().replace(/[\s-]/g, "");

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

  const q = squash(query);
  const matched = devices.filter((d) =>
    [d.name, d.deviceId, d.directAddr].some((v) => v && squash(v).includes(q))
  );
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
      </div>

      {groups.length === 0 ? (
        <p className="browser-empty">没有符合条件的设备</p>
      ) : (
        groups.map((g) => (
          <section key={g.id} className="device-group">
            <h2 className="group-title">
              {g.title} · {g.rows.length}
            </h2>
            <div className="device-grid">{g.rows.map(renderCard)}</div>
          </section>
        ))
      )}
    </>
  );
}
