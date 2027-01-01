import { useEffect, useState } from "react";
import { AlertTriangle, Monitor } from "lucide-react";
import { explain } from "./explain";
import type { ClientStatus, NativeAction, StreamProfile } from "./types";

export type ConnectPayload = Extract<NativeAction, { type: "connect" }>["payload"];

export interface Attempt {
  payload: ConnectPayload;
  title: string;
  route: string;
  /** 发起时已有的旧错误，用来区分本次失败 */
  staleError?: string | null;
  staleAttempt?: number;
  /** 原生端是否已经响应过本次连接 */
  started: boolean;
}

const PROFILE_NAMES: Record<StreamProfile, string> = {
  office: "办公清晰",
  balanced: "均衡",
  gaming: "游戏高刷",
};

export function ConnectDialog({
  attempt,
  client,
  onClose,
  onRetry,
}: {
  attempt: Attempt;
  client: ClientStatus;
  onClose: () => void;
  onRetry: (payload: ConnectPayload) => void;
}) {
  const error = attempt.started && !client.connecting ? client.lastError : null;
  const failure = error ? explain(error, client.errorKind) : null;
  const [seconds, setSeconds] = useState(0);

  useEffect(() => {
    setSeconds(0);
    if (error) return;
    const timer = window.setInterval(() => setSeconds((s) => s + 1), 1000);
    return () => window.clearInterval(timer);
  }, [attempt.payload, error]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  return (
    <div className="modal-backdrop">
      <div
        className={`modal-card connect-card ${error ? "failed" : ""}`}
        role="dialog"
        aria-modal="true"
        aria-labelledby="connect-title"
      >
        <span className="connect-icon">
          {error ? <AlertTriangle size={26} /> : <Monitor size={26} />}
        </span>
        <h3 id="connect-title" className="modal-title">
          {failure ? failure.title : "正在连接"}
        </h3>
        <p className="connect-target">{attempt.title}</p>
        {failure ? (
          <>
            <p className="connect-error">{failure.hint}</p>
            <details className="connect-details">
              <summary>技术详情</summary>
              <code className="selectable">{error}</code>
            </details>
          </>
        ) : (
          <div className="connect-progress" role="progressbar" aria-label="连接中" />
        )}

        <dl className="connect-facts">
          <dt>线路</dt>
          <dd>{attempt.route}</dd>
          <dt>画质</dt>
          <dd>{PROFILE_NAMES[attempt.payload.profile]}{attempt.payload.maxHeight ? ` · 最高 ${attempt.payload.maxHeight}p` : ""}</dd>
          {!error && (
            <>
              <dt>已等待</dt>
              <dd>{seconds} 秒</dd>
            </>
          )}
        </dl>
        {!error && seconds >= 10 && (
          <p className="connect-tip">
            等待较久。请确认对方已开启被控，且连接密码一致。
          </p>
        )}

        <div className="connect-actions">
          <button type="button" className="btn-secondary" onClick={onClose} autoFocus>
            {error ? "关闭" : "在后台继续"}
          </button>
          {error && (
            <button
              type="button"
              className="btn-primary"
              onClick={() => onRetry(attempt.payload)}
            >
              重试
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
