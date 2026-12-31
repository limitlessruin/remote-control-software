import { useEffect, useState, type ReactNode } from "react";
import { AlertTriangle, X } from "lucide-react";
import type { ClientStatus } from "./types";
import type { Attempt, ConnectPayload } from "./ConnectDialog";

const STAGES = {
  finding: "正在查找设备",
  direct: "正在尝试直连",
  relay: "正在通过中继连接",
  handshake: "正在等待对方响应",
};

type Explanation = { title: string; hint: string; password?: boolean };

const KINDS: Record<string, Explanation> = {
  wrongPassword: { title: "连接密码不正确", hint: "请确认手机和电脑的连接密码相同，并且电脑上的 RCS 已更新。", password: true },
  wrongRelayPassword: { title: "中继密码不正确", hint: "请在设置里检查中继密码。", password: true },
  hostNotVerified: { title: "无法确认对方身份", hint: "对方没能证明它知道你的连接密码，可能不是你的电脑，已停止连接。" },
  incompatible: { title: "版本不兼容", hint: "请把两台设备上的 RCS 都更新到最新版。" },
  offline: { title: "设备不在线", hint: "请在那台电脑上打开 RCS，并开启「允许控制本机」。" },
  hostClosed: { title: "对方已断开", hint: "对方关闭了 RCS，或者正在重新启动。" },
  gaveUp: { title: "远控已断开", hint: "网络中断后自动重连没有成功。请检查两边的网络，再重新连接。" },
};

/** Turns the transport's errors into something to act on. The raw text stays available. */
export function explain(raw: string, kind?: string | null): Explanation {
  if (kind && KINDS[kind]) return KINDS[kind];
  const has = (pattern: RegExp) => pattern.test(raw);
  const locked = raw.match(/(中继|连接)密码错误次数过多，(请在 .+?后再试)/);
  if (locked)
    return { title: `${locked[1]}密码错误次数过多`, hint: `对方已暂停验证密码，${locked[2]}。重试前请先核对${locked[1]}密码。`, password: true };
  if (has(/invalid socket address/i))
    return { title: "地址格式不正确", hint: "请填写 IP 和端口，例如 192.168.1.10:29500。" };
  if (has(/public relay server|relay ConnectOffer|resolve address|no addresses/i))
    return { title: "连不上中继服务器", hint: "请检查手机网络，以及设置里的中继地址。" };
  if (has(/unreachable|no route|network is down|not permitted/i))
    return { title: "网络不可用", hint: "请检查手机网络，并允许 RCS 使用本地网络。" };
  if (has(/中继握手超时|timed out|timeout|没有回应/i))
    return { title: "连接超时", hint: "对方没有响应。请确认电脑没有休眠，且 RCS 正在被控。" };
  return { title: "连接失败", hint: "请稍后重试。" };
}

export function Sheet({ label, onClose, children }: {
  label: string; onClose: () => void; children: ReactNode;
}) {
  // The keyboard covers the page without resizing it, so follow the visible part.
  const [area, setArea] = useState({ top: 0, height: window.innerHeight });
  useEffect(() => {
    const view = window.visualViewport;
    if (!view) return;
    const update = () => setArea({ top: view.offsetTop, height: view.height });
    update();
    view.addEventListener("resize", update);
    view.addEventListener("scroll", update);
    return () => {
      view.removeEventListener("resize", update);
      view.removeEventListener("scroll", update);
    };
  }, []);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });
  return <div className="m-backdrop" style={area}
    onClick={e => e.target === e.currentTarget && onClose()}>
    <div className="m-sheet" role="dialog" aria-modal="true" aria-label={label}>{children}</div>
  </div>;
}

export function SheetTitle({ title, onClose }: { title: string; onClose: () => void }) {
  return <header className="m-sheet-title">
    <h2>{title}</h2>
    <button className="m-icon" aria-label="关闭" onClick={onClose}><X /></button>
  </header>;
}

export function ConnectSheet({ attempt, client, cancel, retry, openSettings }: {
  attempt: Attempt;
  client: ClientStatus;
  cancel: () => void;
  retry: (payload: ConnectPayload) => void;
  openSettings: () => void;
}) {
  const error = attempt.started && !client.connecting ? client.lastError : null;
  const [seconds, setSeconds] = useState(0);
  useEffect(() => {
    setSeconds(0);
    if (error) return;
    const timer = window.setInterval(() => setSeconds(s => s + 1), 1000);
    return () => window.clearInterval(timer);
  }, [attempt.payload, error]);

  if (error) {
    const { title, hint, password } = explain(error, client.errorKind);
    return <Sheet label={title} onClose={cancel}>
      <div className="m-connect" role="alert">
        <span className="m-connect-icon failed"><AlertTriangle /></span>
        <h2>{title}</h2>
        <p>{attempt.title}</p>
        <p>{hint}</p>
        <details><summary>技术详情</summary><code className="selectable">{error}</code></details>
      </div>
      <button className="m-primary" onClick={() => retry(attempt.payload)}>重试</button>
      {password && <button className="m-secondary" onClick={openSettings}>去设置里改密码</button>}
      <button className="m-secondary" onClick={cancel}>关闭</button>
    </Sheet>;
  }
  return <Sheet label="正在连接" onClose={() => {}}>
    <div className="m-connect">
      <span className="m-spinner" />
      <h2>{attempt.title}</h2>
      <p aria-live="polite">{client.stage ? STAGES[client.stage] : "正在准备"}</p>
      <p className="m-faint">{seconds >= 10 ? "等待较久，可以取消后检查电脑是否已开启被控" : `已等待 ${seconds} 秒`}</p>
    </div>
    <button className="m-secondary" onClick={cancel}>取消连接</button>
  </Sheet>;
}
