import { useEffect, useState } from "react";
import {
  Cable,
  FolderSync,
  KeyRound,
  LoaderCircle,
  Minus,
  PlusCircle,
  ShieldCheck,
  SquareTerminal,
  X,
} from "lucide-react";
import { hasNativeBridge } from "./bridge";
import type { RcsConfig, UnifiedDevice } from "./types";
import { dispatchEvents, nextId, send, useToolEvents } from "./toolBridge";
import { FileTransfer } from "./FileTransfer";
import { Terminals } from "./Terminals";
import "./tools.css";

export const toolTabs = [
  { key: "files", title: "文件传输", Icon: FolderSync },
  { key: "terminal", title: "终端", Icon: SquareTerminal },
  { key: "ports", title: "端口映射", Icon: Cable },
] as const;
export type ToolTab = (typeof toolTabs)[number]["key"];
const verifiedKeys = new Map<string, string>();

interface Props {
  device: UnifiedDevice;
  config: RcsConfig;
  tab: ToolTab;
  minimized: boolean;
  change: (tab: ToolTab, minimized: boolean) => void;
  close: () => void;
}

export function DeviceTools({ device, config, tab, minimized, change, close }: Props) {
  const [route, setRoute] = useState("");
  const [fingerprint, setFingerprint] = useState("");
  const [error, setError] = useState("");
  const [user, setUser] = useState("");
  const [password, setPassword] = useState("");
  const [pending, setPending] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const [filesOpened, setFilesOpened] = useState(tab === "files");
  const identity = device.deviceId || device.directAddr || device.key;
  const known = verifiedKeys.get(identity);
  useEffect(() => {
    if (tab === "files") setFilesOpened(true);
  }, [tab]);
  useEffect(() => {
    if (error) return;
    if (!hasNativeBridge()) {
      setError("请在 RCS 应用内使用远端工具");
      return;
    }
    window.__rcsTools = dispatchEvents;
    const start = window.setTimeout(
      () =>
        send("open", {
          target: {
            address: device.directAddr || "",
            device: device.deviceId || "",
            relay: config.relayAddr.trim(),
            force: config.forceRelay,
            token: device.token,
          },
        }),
      0,
    );
    const poll = window.setInterval(() => send("poll"), 32);
    return () => {
      clearTimeout(start);
      clearInterval(poll);
      window.__rcsTools = undefined;
      send("close");
    };
  }, [error]);

  useToolEvents((event) => {
    if (event.type === "verify") setFingerprint(event.fingerprint);
    if (event.type === "ready") {
      setRoute(event.route);
      verifiedKeys.set(identity, fingerprint);
      setPending(false);
    }
    if (event.type === "error") {
      setError(event.error);
      setRoute("");
      setPassword("");
      setPending(false);
      setConfirm(false);
    }
  });

  return (
    <>
      {minimized && (
        <button className="tools-restore" onClick={() => change(tab, false)}>
          <SquareTerminal size={16} />
          {device.name} · {error ? "连接失败" : "返回远端工具"}
        </button>
      )}
      <div className="modal-backdrop tools-overlay" hidden={minimized}>
        <section role="dialog" aria-label="远端工具" aria-modal="true" className="tools-window">
          <header className="tools-header">
            <strong title={device.name}>{device.name}</strong>
            <small className={route ? "connected" : ""}>
              {route ? "已连接 · " + route : error ? "未连接" : "连接中"}
            </small>
            <nav>
              {toolTabs.map(({ key, Icon, title }) => (
                <button
                  key={key}
                  className={tab === key ? "current" : ""}
                  onClick={() => change(key, false)}
                >
                  <Icon size={15} />
                  {title}
                </button>
              ))}
            </nav>
            <button title="最小化，保留连接" onClick={() => change(tab, true)}>
              <Minus size={17} />
            </button>
            <button title="关闭工具" onClick={() => (route ? setConfirm(true) : close())}>
              <X size={17} />
            </button>
          </header>
          {!route ? (
            <div className="tools-login">
              {error ? (
                <>
                  <h3>未能连接到 {device.name}</h3>
                  <p className="tool-error">{error}</p>
                  <button
                    className="primary"
                    onClick={() => {
                      setError("");
                      setFingerprint("");
                    }}
                  >
                    重新连接
                  </button>
                </>
              ) : fingerprint ? (
                <form
                  onSubmit={(e) => {
                    e.preventDefault();
                    setPending(true);
                    send("login", { login: { fingerprint, user: user.trim(), password } });
                    setPassword("");
                  }}
                >
                  <ShieldCheck size={28} color="var(--brand-blue)" />
                  <h3>登录远端 SSH 账号</h3>
                  <p>
                    请核对 {device.name} 的 SSH 主机指纹。确认后使用远端系统账号登录，密码不会保存。
                  </p>
                  <code className="selectable">{fingerprint}</code>
                  {known && known !== fingerprint && (
                    <p className="tool-error">主机指纹已变化，请向设备所有者核实后再连接。</p>
                  )}
                  <input
                    required
                    aria-label="系统账号"
                    autoComplete="off"
                    placeholder="远端系统账号"
                    value={user}
                    onChange={(e) => setUser(e.target.value)}
                  />
                  <input
                    required
                    aria-label="系统密码"
                    autoComplete="off"
                    type="password"
                    placeholder="系统密码"
                    value={password}
                    onChange={(e) => setPassword(e.target.value)}
                  />
                  <button className="primary" disabled={!user.trim() || !password || pending}>
                    <KeyRound size={15} />
                    {pending ? "正在登录…" : "确认指纹并登录"}
                  </button>
                </form>
              ) : (
                <>
                  <LoaderCircle className="tool-spinner" size={26} />
                  <h3>正在连接 {device.name}</h3>
                  <p>远端需启用 SSH 服务，并在 RCS 设置中开启「允许 SSH 工具」。</p>
                </>
              )}
            </div>
          ) : (
            <>
              {filesOpened && (
                <FileTransfer
                  hidden={tab !== "files"}
                  localName={config.hostName}
                  remoteName={device.name}
                />
              )}
              <Terminals hidden={tab !== "terminal" || minimized} />
              <Ports hidden={tab !== "ports"} />
            </>
          )}
          {confirm && (
            <div className="modal-backdrop">
              <div className="modal-card">
                <h3>断开工具连接？</h3>
                <p>正在进行的传输、终端会话和端口映射都会停止。最小化可以让它们继续运行。</p>
                <div className="modal-footer">
                  <button onClick={() => setConfirm(false)}>取消</button>
                  <button className="primary" onClick={close}>
                    断开连接
                  </button>
                </div>
              </div>
            </div>
          )}
        </section>
      </div>
    </>
  );
}

interface Rule {
  id: number;
  name: string;
  local: number;
  host: string;
  port: number;
  status: "启动中" | "监听中" | "停止中" | "已停止";
  error?: string;
}

function Ports({ hidden }: { hidden: boolean }) {
  const [rules, setRules] = useState<Rule[]>([]);
  const [adding, setAdding] = useState(false);
  const [error, setError] = useState("");
  const update = (id: number, patch: Partial<Rule>) =>
    setRules((list) => list.map((r) => (r.id === id ? { ...r, ...patch } : r)));
  useToolEvents((e) => {
    if (e.type === "listening") update(e.id, { status: "监听中" });
    if (e.type === "end") update(e.id, { status: "已停止", error: e.error });
    if (e.type === "forwardError") update(e.id, { error: e.error });
  });
  const add = () => {
    setAdding(true);
    setError("");
  };
  return (
    <section hidden={hidden} className="tool-page">
      <div className="tool-panel rules">
        <div className="tool-bar">
          <strong>映射列表</strong>
          <small>TCP · 仅本机可访问</small>
          <button onClick={add}>
            <PlusCircle size={14} />
            添加
          </button>
        </div>
        <div className="tool-scroll">
          <table>
            <thead>
              <tr>
                {["名称", "本地端口", "目标地址", "目标端口", "映射状态", "操作"].map((h) => (
                  <th key={h}>{h}</th>
                ))}
              </tr>
            </thead>
            <tbody>
              {rules.map((r) => (
                <tr key={r.id}>
                  <td>{r.name}</td>
                  <td>{r.local}</td>
                  <td>{r.host}</td>
                  <td>{r.port}</td>
                  <td>
                    <span className={r.status === "监听中" ? "connected" : ""}>{r.status}</span>
                    {r.error && <small className="tool-error">{r.error}</small>}
                  </td>
                  <td>
                    {r.status === "已停止" ? (
                      <>
                        <button
                          onClick={() => {
                            const id = nextId();
                            update(r.id, { id, status: "启动中", error: undefined });
                            send("forward", { ...r, id });
                          }}
                        >
                          启动
                        </button>
                        <button
                          onClick={() => setRules((list) => list.filter((v) => v.id !== r.id))}
                        >
                          删除
                        </button>
                      </>
                    ) : (
                      <button
                        disabled={r.status === "停止中"}
                        onClick={() => {
                          update(r.id, { status: "停止中" });
                          send("stop", { id: r.id });
                        }}
                      >
                        停止
                      </button>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          {!rules.length && (
            <div className="tool-empty">
              <Cable size={42} strokeWidth={1.4} />
              <span>暂无映射规则</span>
              <button onClick={add}>添加</button>
            </div>
          )}
        </div>
      </div>
      {adding && (
        <div className="modal-backdrop">
          <form
            className="modal-card"
            onSubmit={(e) => {
              e.preventDefault();
              const data = new FormData(e.currentTarget);
              const local = Number(data.get("local"));
              const name = String(data.get("name")).trim(),
                host = String(data.get("host")).trim();
              if (!name || !host) return setError("请填写名称与目标地址");
              if (rules.some((r) => r.local === local)) return setError("此本地端口已有规则");
              const rule = { name, local, host, port: Number(data.get("port")), id: nextId() };
              setRules((list) => [...list, { ...rule, status: "启动中" }]);
              send("forward", rule);
              setAdding(false);
            }}
          >
            <h3>添加端口映射</h3>
            <p>将本机 127.0.0.1 上的 TCP 连接转发到远端可访问的目标。</p>
            <label>
              名称
              <input required name="name" maxLength={50} placeholder="例如，开发服务" />
            </label>
            <label>
              本地端口
              <input required name="local" type="number" min="1" max="65535" placeholder="8080" />
            </label>
            <label>
              目标地址
              <input required name="host" defaultValue="127.0.0.1" />
            </label>
            <label>
              目标端口
              <input required name="port" type="number" min="1" max="65535" placeholder="80" />
            </label>
            {error && <p className="tool-error">{error}</p>}
            <div className="modal-footer">
              <button type="button" onClick={() => setAdding(false)}>
                取消
              </button>
              <button className="primary">添加并启动</button>
            </div>
          </form>
        </div>
      )}
    </section>
  );
}
