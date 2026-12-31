import { useEffect, useState, type ReactNode } from "react";
import { AlertTriangle, X } from "lucide-react";
import { explain } from "./explain";
import type { ClientStatus } from "./types";
import type { Attempt, ConnectPayload } from "./ConnectDialog";

const STAGES = {
  finding: "正在查找设备",
  direct: "正在尝试直连",
  relay: "正在通过中继连接",
  handshake: "正在等待对方响应",
};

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
