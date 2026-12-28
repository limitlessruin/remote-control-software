import { useEffect, useRef, useState } from "react";
import {
  ArrowLeft,
  ArrowRight,
  ArrowUp,
  File,
  Folder,
  FolderPlus,
  House,
  RefreshCw,
  X,
} from "lucide-react";
import { nextId, send, useToolEvents, type Listing } from "./toolBridge";

function formatSize(bytes: number) {
  const i = Math.min(4, Math.floor(Math.log2(Math.max(bytes, 1)) / 10));
  return (bytes / 1024 ** i).toFixed(i ? 1 : 0) + " " + ["B", "KB", "MB", "GB", "TB"][i];
}

function usePane(remote: boolean) {
  const [list, setList] = useState<Listing>({ path: "", entries: [] });
  const [draft, setDraft] = useState("");
  const [selected, select] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [history, setHistory] = useState<string[]>([]);
  const request = useRef({ id: 0, back: false });
  const refreshAfterLoad = useRef(false);
  const load = (path = list.path, mkdir?: string, back = false) => {
    request.current = { id: nextId(), back };
    setBusy(true);
    setError("");
    send("list", { id: request.current.id, remote, path, mkdir });
  };
  useEffect(() => {
    const timer = setTimeout(() => load(), 0);
    return () => clearTimeout(timer);
  }, []);
  useEffect(() => {
    if (!busy && refreshAfterLoad.current) {
      refreshAfterLoad.current = false;
      load();
    }
  }, [busy]);
  useToolEvents((e) => {
    if (e.type !== "end" || e.id !== request.current.id) return;
    setBusy(false);
    if (e.error || !e.data || typeof e.data === "string") {
      setError(e.error || "无法读取目录");
      setDraft(list.path);
      return;
    }
    if (list.path !== e.data.path) {
      if (request.current.back) setHistory(history.slice(0, -1));
      else if (list.path) setHistory([...history, list.path]);
      select([]);
    } else {
      const names = new Set(e.data.entries.map((item) => item.name));
      select((prev) => prev.filter((name) => names.has(name)));
    }
    setDraft(e.data.path);
    setList(e.data);
  });
  const refresh = () => {
    if (busy) refreshAfterLoad.current = true;
    else load();
  };
  return { remote, list, draft, setDraft, selected, select, busy, error, history, load, refresh };
}

function Pane({ pane }: { pane: ReturnType<typeof usePane> }) {
  const { remote, list, draft, setDraft, selected, select, busy, error, history, load } = pane;
  const [creating, setCreating] = useState(false);
  const [name, setName] = useState("");
  const files = list.entries.filter((item) => !item.dir);
  const separator = list.path.includes("\\") ? "\\" : "/";
  // Above the drives of a Windows machine, the entries are full paths themselves.
  const child = (name: string) =>
    /^[A-Z]:\\$/.test(name) ? name : list.path.replace(/[\\/]$/, "") + separator + name;
  return (
    <section className="tool-panel file-pane">
      <form
        className="file-path"
        onSubmit={(e) => {
          e.preventDefault();
          load(draft);
        }}
      >
        <button
          type="button"
          title="后退"
          disabled={!history.length || busy}
          onClick={() => load(history[history.length - 1], undefined, true)}
        >
          <ArrowLeft />
        </button>
        <button
          type="button"
          title="上一级"
          disabled={!list.parent || busy}
          onClick={() => load(list.parent)}
        >
          <ArrowUp />
        </button>
        <button type="button" title="初始目录" onClick={() => load("")}>
          <House />
        </button>
        <button type="button" title="刷新" disabled={busy} onClick={() => load()}>
          <RefreshCw className={busy ? "tool-spinner" : ""} />
        </button>
        <button
          type="button"
          title="新建文件夹"
          disabled={!list.path || busy}
          onClick={() => setCreating(true)}
        >
          <FolderPlus />
        </button>
        <input
          aria-label={remote ? "远端路径" : "本机路径"}
          value={draft}
          placeholder="输入路径并回车"
          title={draft}
          onChange={(e) => setDraft(e.target.value)}
        />
      </form>
      {creating && (
        <form
          className="file-path"
          onSubmit={(e) => {
            e.preventDefault();
            load(list.path, name.trim());
            setCreating(false);
            setName("");
          }}
        >
          <input
            required
            autoFocus
            placeholder="文件夹名称"
            value={name}
            onChange={(e) => setName(e.target.value)}
          />
          <button disabled={!name.trim()}>创建</button>
          <button type="button" onClick={() => setCreating(false)}>
            <X />
          </button>
        </form>
      )}
      {error && <div className="tool-error">{error}</div>}
      <div className="tool-scroll" key={list.path}>
        <table>
          <thead>
            <tr>
              <th>
                <input
                  type="checkbox"
                  aria-label="全选文件"
                  disabled={!files.length}
                  checked={files.length > 0 && files.every((f) => selected.includes(f.name))}
                  onChange={(e) => select(e.target.checked ? files.map((f) => f.name) : [])}
                />
                名称
              </th>
              <th>修改日期</th>
              <th>类型</th>
              <th>大小</th>
            </tr>
          </thead>
          <tbody>
            {list.entries.map((item) => {
              const checked = selected.includes(item.name);
              const toggle = () =>
                select((prev) =>
                  checked ? prev.filter((n) => n !== item.name) : [...prev, item.name],
                );
              const kind = item.dir
                ? "文件夹"
                : item.name.lastIndexOf(".") > 0
                  ? item.name.split(".").pop()!.toUpperCase()
                  : "文件";
              return (
                <tr key={item.name} className={checked ? "chosen" : ""}>
                  <td>
                    <div className="entry">
                      {!item.dir && (
                        <input
                          type="checkbox"
                          checked={checked}
                          onChange={toggle}
                          aria-label={item.name}
                        />
                      )}
                      <button
                        title={item.name}
                        onClick={() => (item.dir ? load(child(item.name)) : toggle())}
                      >
                        {item.dir ? (
                          <Folder color="#4696df" fill="#d1eaff" />
                        ) : (
                          <File color="#8996a6" />
                        )}
                        <span>{item.name}</span>
                      </button>
                    </div>
                  </td>
                  <td>
                    {item.modified ? new Date(item.modified * 1000).toLocaleDateString() : "—"}
                  </td>
                  <td title={kind}>{kind}</td>
                  <td>{item.dir ? "—" : formatSize(item.size)}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
        {!list.entries.length && !error && (
          <div className="tool-empty">{busy ? "读取中…" : "空文件夹"}</div>
        )}
      </div>
    </section>
  );
}

interface Task {
  id: number;
  name: string;
  size: number;
  local: string;
  remote: string;
  upload: boolean;
  state: "等待中" | "传输中" | "已暂停" | "取消中" | "已取消" | "已完成" | "失败";
  bytes: number;
  error?: string;
}

const finished = (t: Task) => ["已完成", "已取消", "失败"].includes(t.state);
const running = (t: Task) => !finished(t) && t.state !== "取消中" && t.state !== "已暂停";

export function FileTransfer({
  hidden,
  localName,
  remoteName,
}: {
  hidden: boolean;
  localName: string;
  remoteName: string;
}) {
  const local = usePane(false),
    remote = usePane(true);
  const [tasks, setTasks] = useState<Task[]>([]);
  const update = (id: number, patch: Partial<Task>) =>
    setTasks((list) => list.map((t) => (t.id === id ? { ...t, ...patch } : t)));
  useToolEvents((e) => {
    if (e.type !== "progress" && e.type !== "end") return;
    const task = tasks.find((t) => t.id === e.id);
    if (!task) return;
    if (e.type === "progress") {
      setTasks((list) =>
        list.map((t) =>
          t.id === e.id ? { ...t, bytes: e.bytes, state: running(t) ? "传输中" : t.state } : t,
        ),
      );
    } else if (e.error) update(e.id, { state: "失败", error: e.error });
    else if (e.data === "cancelled") update(e.id, { state: "已取消" });
    else {
      update(e.id, { state: "已完成", bytes: task.size });
      const target = task.upload ? remote : local;
      if (target.list.path === (task.upload ? task.remote : task.local)) target.refresh();
    }
  });
  function transfer(upload: boolean) {
    const source = upload ? local : remote;
    const jobs = source.list.entries
      .filter((f) => !f.dir && source.selected.includes(f.name))
      .map((f) => {
        const file = {
          name: f.name,
          size: f.size,
          upload,
          local: local.list.path,
          remote: remote.list.path,
        };
        const id = nextId();
        send("transfer", { id, file });
        return { id, ...file, state: "等待中" as const, bytes: 0 };
      });
    setTasks((prev) => [...jobs, ...prev]);
    source.select([]);
  }
  function control(t: Task, action: "pause" | "resume" | "cancel") {
    const paused = action === "pause";
    update(t.id, { state: action === "cancel" ? "取消中" : paused ? "已暂停" : "等待中" });
    send(action === "cancel" ? "stop" : "pause", { id: t.id, paused });
  }
  const ready = local.list.path && remote.list.path && !local.busy && !remote.busy;
  const canCancel = (t: Task) => !finished(t) && t.state !== "取消中";
  const paused = (t: Task) => t.state === "已暂停";
  return (
    <section className="tool-page transfer-page" hidden={hidden}>
      <div className="file-head">
        <strong title={localName}>
          {localName} <small>本机</small>
        </strong>
        <button disabled={!ready || !local.selected.length} onClick={() => transfer(true)}>
          发送
          <ArrowRight size={14} />
        </button>
        <button disabled={!ready || !remote.selected.length} onClick={() => transfer(false)}>
          <ArrowLeft size={14} />
          发送
        </button>
        <strong title={remoteName}>
          <small>远端</small> {remoteName}
        </strong>
      </div>
      <div className="file-panes">
        <Pane pane={local} />
        <Pane pane={remote} />
      </div>
      <section className="tool-panel transfer-list">
        <div className="tool-bar">
          <strong>传输列表</strong>
          <button
            disabled={!tasks.some(paused)}
            onClick={() => tasks.filter(paused).forEach((t) => control(t, "resume"))}
          >
            全部开始
          </button>
          <button
            disabled={!tasks.some(running)}
            onClick={() => tasks.filter(running).forEach((t) => control(t, "pause"))}
          >
            全部暂停
          </button>
          <button
            disabled={!tasks.some(canCancel)}
            onClick={() => tasks.filter(canCancel).forEach((t) => control(t, "cancel"))}
          >
            全部取消
          </button>
          <button
            disabled={!tasks.some(finished)}
            onClick={() => setTasks(tasks.filter((t) => !finished(t)))}
          >
            清除完结任务
          </button>
        </div>
        <div className="tool-scroll">
          <table>
            <thead>
              <tr>
                {["名称", "状态", "大小", "发送路径", "接收路径", "操作"].map((h) => (
                  <th key={h}>{h}</th>
                ))}
              </tr>
            </thead>
            <tbody>
              {tasks.map((t) => (
                <tr key={t.id}>
                  <td title={t.name}>{t.name}</td>
                  <td title={t.error} className={t.error ? "tool-error" : ""}>
                    {t.state}
                    {t.error
                      ? " · " + t.error
                      : running(t) && t.size > 0
                        ? " " + Math.floor((t.bytes * 100) / t.size) + "%"
                        : ""}
                  </td>
                  <td>{formatSize(t.size)}</td>
                  {(t.upload ? [t.local, t.remote] : [t.remote, t.local]).map((p, i) => (
                    <td key={i} title={p}>
                      {p}
                    </td>
                  ))}
                  <td>
                    {canCancel(t) && (
                      <>
                        <button onClick={() => control(t, paused(t) ? "resume" : "pause")}>
                          {paused(t) ? "开始" : "暂停"}
                        </button>
                        <button onClick={() => control(t, "cancel")}>取消</button>
                      </>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          {!tasks.length && <div className="tool-empty">选择文件后，点击发送</div>}
        </div>
      </section>
    </section>
  );
}
