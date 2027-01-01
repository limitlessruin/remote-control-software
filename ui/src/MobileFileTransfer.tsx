import { useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowDownCircle,
  ArrowUp,
  ArrowUpCircle,
  ChevronLeft,
  ChevronRight,
  Download,
  File,
  Folder,
  FolderPlus,
  House,
  Image,
  RefreshCw,
  Share,
  ShieldAlert,
  Upload,
  X,
} from "lucide-react";
import { hasNativeBridge, sendNativeAction } from "./bridge";
import { usePane } from "./FileTransfer";
import {
  applyToolEventToTasks,
  canCancel,
  childPath,
  explainToolError,
  folderDisplayName,
  formatSize,
  interruptActiveTasks,
  isDefaultPassword,
  isFinished,
  isNameConflictError,
  isRunning,
  type TransferTask,
} from "./fileTransferLogic";
import { Sheet } from "./MobileConnect";
import { dispatchEvents, nextId, send, useToolEvents, type MobileFilesEvent } from "./toolBridge";
import type { RcsConfig, UnifiedDevice } from "./types";

interface Props {
  device: UnifiedDevice;
  config: RcsConfig;
  wide: boolean;
  onClose: () => void;
  onOpenSettings: () => void;
}

export function MobileFileTransfer({ device, config, wide, onClose, onOpenSettings }: Props) {
  const effectiveToken = device.token || config.token;
  const blockedByDefaultPassword = isDefaultPassword(effectiveToken);

  const [route, setRoute] = useState("");
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [tasks, setTasks] = useState<TransferTask[]>([]);
  const [picking, setPicking] = useState(false);
  const [pickErrors, setPickErrors] = useState<string[]>([]);
  const [creatingFolder, setCreatingFolder] = useState(false);
  const [folderName, setFolderName] = useState("");
  const [confirmLeave, setConfirmLeave] = useState(false);

  const tasksRef = useRef(tasks);
  tasksRef.current = tasks;

  const remote = usePane(true, Boolean(route));
  const remotePathRef = useRef(remote.list.path);
  remotePathRef.current = remote.list.path;
  const remoteRefreshRef = useRef(remote.refresh);
  remoteRefreshRef.current = remote.refresh;

  useEffect(() => {
    if (blockedByDefaultPassword) return;
    if (!hasNativeBridge()) {
      setError("请在 RCS 应用内使用文件传输");
      return;
    }
    setRoute("");
    setError("");
    window.__rcsTools = dispatchEvents;
    window.__rcsMobileFiles = (event: MobileFilesEvent) => {
      if (event.type === "picked") {
        setPicking(false);
        if (event.errors?.length) setPickErrors(event.errors);
        const currentRemote = remotePathRef.current;
        if (!currentRemote || !event.items.length) {
          for (const item of event.items) {
            sendNativeAction({ type: "discardUpload", payload: { id: item.stagingId } });
          }
          return;
        }
        const jobs: TransferTask[] = event.items.map((item) => {
          const id = nextId();
          send("transfer", {
            id,
            file: {
              name: item.name,
              size: item.size,
              upload: true,
              local: "",
              remote: currentRemote,
              stagingId: item.stagingId,
            },
          });
          return {
            id,
            name: item.name,
            size: item.size,
            local: "",
            remote: currentRemote,
            upload: true,
            state: "等待中",
            bytes: 0,
          };
        });
        setTasks((prev) => [...jobs, ...prev]);
        return;
      }
      if (event.type === "interrupted") {
        setPicking(false);
        setRoute("");
        setError(event.reason);
        setTasks((prev) => interruptActiveTasks(prev, event.reason));
      }
    };

    const start = window.setTimeout(
      () =>
        send("open", {
          target: {
            address: device.directAddr || "",
            device: device.deviceId || "",
            relay: config.relayAddr.trim(),
            relayToken: config.relayToken,
            force: config.forceRelay,
            token: effectiveToken,
          },
        }),
      0,
    );
    const poll = window.setInterval(() => send("poll"), 32);
    return () => {
      clearTimeout(start);
      clearInterval(poll);
      window.__rcsTools = undefined;
      window.__rcsMobileFiles = undefined;
      send("close");
    };
  }, [attempt, blockedByDefaultPassword, device.deviceId, device.directAddr, config.relayAddr, config.relayToken, config.forceRelay, effectiveToken]);

  useToolEvents((event) => {
    if (event.type === "ready") {
      setRoute(event.route);
      setError("");
      return;
    }
    if (event.type === "error") {
      setRoute("");
      setError(event.error);
      setPicking(false);
      setTasks((prev) => applyToolEventToTasks(prev, event).tasks);
      return;
    }
    if (event.type !== "progress" && event.type !== "end") return;
    const { completed } = applyToolEventToTasks(tasksRef.current, event);
    setTasks((prev) => applyToolEventToTasks(prev, event).tasks);
    if (completed) {
      if (completed.upload) {
        if (remotePathRef.current === completed.remote) remoteRefreshRef.current();
      } else {
        sendNativeAction({ type: "shareDownloadedFile", payload: { name: completed.name } });
      }
    }
  });

  const activeCount = tasks.filter(canCancel).length;
  const finishedCount = tasks.filter(isFinished).length;
  const explained = blockedByDefaultPassword
    ? explainToolError("", effectiveToken)
    : error
      ? explainToolError(error, effectiveToken)
      : null;

  const requestBack = () => {
    if (activeCount > 0) setConfirmLeave(true);
    else onClose();
  };

  const startDownload = (name: string, size: number) => {
    if (!route || !remote.list.path) return;
    const id = nextId();
    const job: TransferTask = {
      id,
      name,
      size,
      local: "",
      remote: remote.list.path,
      upload: false,
      state: "等待中",
      bytes: 0,
    };
    setTasks((prev) => [job, ...prev]);
    send("transfer", {
      id,
      file: { name, size, upload: false, local: "", remote: remote.list.path },
    });
  };

  const pickUpload = (kind: "photos" | "files") => {
    if (!route || !remote.list.path || picking) return;
    setPickErrors([]);
    setPicking(true);
    sendNativeAction({ type: "pickUpload", payload: { kind } });
  };

  const cancelTask = (task: TransferTask) => {
    setTasks((prev) => prev.map((t) => (t.id === task.id ? { ...t, state: "取消中" } : t)));
    send("stop", { id: task.id });
  };

  const shareFile = (name: string) => {
    sendNativeAction({ type: "shareDownloadedFile", payload: { name } });
  };

  const reconnect = () => {
    setError("");
    setAttempt((n) => n + 1);
  };

  const uploadButtons = (
    <div className="m-files-actions">
      <button
        type="button"
        className="m-files-action"
        disabled={!route || !remote.list.path || picking}
        onClick={() => pickUpload("photos")}
      >
        <Image />
        <span>照片与视频</span>
      </button>
      <button
        type="button"
        className="m-files-action"
        disabled={!route || !remote.list.path || picking}
        onClick={() => pickUpload("files")}
      >
        <Upload />
        <span>选取文件</span>
      </button>
    </div>
  );

  const renderTaskRow = (t: TransferTask) => {
    const pct = t.size > 0 ? Math.min(100, Math.floor((t.bytes * 100) / t.size)) : t.state === "已完成" ? 100 : 0;
    const conflict = isNameConflictError(t.error);
    const active = isRunning(t) || t.state === "取消中";
    const statusText = (() => {
      if (t.state === "已完成") return t.upload ? `已上传 · ${formatSize(t.size)}` : `已保存到「文件」· ${formatSize(t.size)}`;
      if (t.state === "已取消") return "已取消";
      if (t.state === "取消中") return "正在取消…";
      if (t.state === "失败") {
        if (conflict) return "失败 · 已存在同名文件（未覆盖）";
        return `失败 · ${t.error || "传输中断"}`;
      }
      if (t.state === "传输中") {
        return `${t.upload ? "上传中" : "下载中"} ${pct}% · ${formatSize(t.bytes)} / ${formatSize(t.size)}`;
      }
      return `${t.upload ? "等待上传" : "等待下载"} · ${formatSize(t.size)}`;
    })();

    return (
      <li key={t.id} className="m-transfer-item">
        <div className="m-transfer-main">
          <span className={`m-transfer-dir ${t.upload ? "up" : "down"}`}>
            {t.upload ? <ArrowUpCircle /> : <ArrowDownCircle />}
          </span>
          <div className="m-transfer-info">
            <strong className="m-transfer-name">{t.name}</strong>
            <span
              className={
                t.state === "失败"
                  ? "m-transfer-meta bad"
                  : t.state === "已完成"
                    ? "m-transfer-meta good"
                    : "m-transfer-meta"
              }
            >
              {statusText}
            </span>
            {active && (
              <div className="m-progress" role="progressbar" aria-valuenow={pct} aria-valuemin={0} aria-valuemax={100}>
                <span style={{ width: `${pct}%` }} />
              </div>
            )}
          </div>
          <div className="m-transfer-ops">
            {canCancel(t) && (
              <button
                type="button"
                className="m-transfer-btn danger"
                onClick={() => cancelTask(t)}
              >
                取消
              </button>
            )}
            {!t.upload && t.state === "已完成" && (
              <button
                type="button"
                className="m-transfer-btn accent"
                onClick={() => shareFile(t.name)}
              >
                <Share />
                <span>分享</span>
              </button>
            )}
            {!t.upload && t.state === "失败" && conflict && (
              <button
                type="button"
                className="m-transfer-btn"
                onClick={() => shareFile(t.name)}
              >
                <Share />
                <span>已有</span>
              </button>
            )}
          </div>
        </div>
      </li>
    );
  };

  const renderTransfersPanel = () => (
    <section className="m-files-transfers" aria-label="传输记录">
      <div className="m-files-section-bar">
        <h2>
          传输记录
          {activeCount > 0 && <span className="m-count">{activeCount} 进行中</span>}
        </h2>
        <div className="m-files-section-ops">
          {picking && <span className="m-preparing">准备文件中…</span>}
          {activeCount > 0 && (
            <button
              type="button"
              className="m-text-btn danger"
              onClick={() => tasks.filter(canCancel).forEach(cancelTask)}
            >
              全部取消
            </button>
          )}
          {finishedCount > 0 && (
            <button
              type="button"
              className="m-text-btn"
              onClick={() => setTasks((prev) => prev.filter((t) => !isFinished(t)))}
            >
              清除已完结
            </button>
          )}
        </div>
      </div>

      {pickErrors.length > 0 && (
        <div className="m-notice m-files-inline-notice" role="alert">
          <div>
            <strong>部分文件未能准备</strong>
            <p>{pickErrors.join("；")}</p>
          </div>
          <button
            type="button"
            className="m-icon"
            aria-label="关闭提示"
            onClick={() => setPickErrors([])}
          >
            <X />
          </button>
        </div>
      )}

      {tasks.length > 0 ? (
        <>
          <ul className="m-list m-transfer-list">{tasks.map(renderTaskRow)}</ul>
          <p className="m-files-hint">下载的文件保存在「文件」App → RCS 文件夹中，不会覆盖同名文件。</p>
        </>
      ) : (
        wide && (
          <div className="m-empty m-files-empty-right">
            <Share />
            <h2>等待传输</h2>
            <p>点选左侧文件即可下载到「文件」App 的 RCS 文件夹并分享，或点上方按钮上传照片与文件。</p>
          </div>
        )
      )}
    </section>
  );

  const renderBrowserPanel = () => (
    <section className="m-files-browser" aria-label="远端文件夹">
      <div className="m-files-toolbar">
        <button
          type="button"
          className="m-icon"
          aria-label="上一级"
          disabled={!route || !remote.list.parent || remote.busy}
          onClick={() => remote.load(remote.list.parent)}
        >
          <ArrowUp />
        </button>
        <button
          type="button"
          className="m-icon"
          aria-label="初始目录"
          disabled={!route || remote.busy}
          onClick={() => remote.load("")}
        >
          <House />
        </button>
        <button
          type="button"
          className="m-icon"
          aria-label="刷新"
          disabled={!route || remote.busy}
          onClick={() => remote.load()}
        >
          <RefreshCw className={remote.busy ? "spinning" : undefined} />
        </button>
        <button
          type="button"
          className="m-icon"
          aria-label="新建文件夹"
          disabled={!route || !remote.list.path || remote.busy}
          onClick={() => setCreatingFolder((v) => !v)}
        >
          <FolderPlus />
        </button>
        <div className="m-files-path" title={remote.list.path}>
          <strong>{folderDisplayName(remote.list.path)}</strong>
          <span>{remote.list.path || "正在读取目录…"}</span>
        </div>
      </div>

      {creatingFolder && (
        <form
          className="m-files-mkdir"
          onSubmit={(e) => {
            e.preventDefault();
            const trimmed = folderName.trim();
            if (!trimmed) return;
            remote.load(remote.list.path, trimmed);
            setFolderName("");
            setCreatingFolder(false);
          }}
        >
          <input
            autoFocus
            placeholder="新建文件夹名称"
            value={folderName}
            onChange={(e) => setFolderName(e.target.value)}
          />
          <button type="submit" className="m-go" disabled={!folderName.trim()}>
            创建
          </button>
          <button
            type="button"
            className="m-icon"
            aria-label="取消新建"
            onClick={() => {
              setCreatingFolder(false);
              setFolderName("");
            }}
          >
            <X />
          </button>
        </form>
      )}

      {remote.error && (
        <div className="m-notice m-files-inline-notice" role="alert">
          <div>
            <strong>无法读取目录</strong>
            <p>{remote.error}</p>
          </div>
          <button type="button" className="m-go" onClick={() => remote.load()}>
            重试
          </button>
        </div>
      )}

      <div className="m-files-scroll">
        {remote.list.entries.length > 0 ? (
          <ul className="m-list m-file-list">
            {remote.list.entries.map((item) => {
              const date = item.modified
                ? new Date(item.modified * 1000).toLocaleDateString("zh-CN")
                : "";
              return (
                <li key={item.name}>
                  <button
                    type="button"
                    className="m-file-row"
                    disabled={!route}
                    onClick={() =>
                      item.dir
                        ? remote.load(childPath(remote.list.path, item.name))
                        : startDownload(item.name, item.size)
                    }
                  >
                    <span className={`m-file-icon ${item.dir ? "dir" : "file"}`}>
                      {item.dir ? <Folder /> : <File />}
                    </span>
                    <span className="m-file-text">
                      <strong>{item.name}</strong>
                      <span>
                        {item.dir ? "文件夹" : formatSize(item.size)}
                        {date && ` · ${date}`}
                      </span>
                    </span>
                    <span className="m-file-tail">
                      {item.dir ? <ChevronRight /> : <Download />}
                    </span>
                  </button>
                </li>
              );
            })}
          </ul>
        ) : (
          !remote.error && (
            <div className="m-empty">
              {remote.busy ? (
                <>
                  <span className="m-spinner" />
                  <p>正在读取远端文件夹…</p>
                </>
              ) : (
                <>
                  <Folder />
                  <h2>空文件夹</h2>
                  <p>可以点上方按钮上传照片或文件到这里。</p>
                </>
              )}
            </div>
          )
        )}
      </div>
    </section>
  );

  const showFullScreenState = !route && tasks.length === 0;

  return (
    <div className="m-files-page">
      <header className="m-files-header">
        <button type="button" className="m-back" onClick={requestBack}>
          <ChevronLeft />
          返回
        </button>
        <div className="m-files-title">
          <h1>{device.name}</h1>
          <span className={`m-badge ${route ? "online" : ""}`}>
            {blockedByDefaultPassword
              ? "需修改密码"
              : route
                ? `已连接 · ${route}`
                : error
                  ? "未连接"
                  : "正在连接"}
          </span>
        </div>
        {wide && route && uploadButtons}
      </header>

      {showFullScreenState ? (
        <main className="m-page m-files-state">
          {explained ? (
            <div className="m-files-card" role="alert">
              <span className={`m-files-state-icon ${explained.kind === "defaultPassword" ? "warn" : "bad"}`}>
                {explained.kind === "defaultPassword" ? <ShieldAlert /> : <AlertTriangle />}
              </span>
              <h2>{explained.title}</h2>
              <p>{explained.detail}</p>
              {error && !blockedByDefaultPassword && (
                <details>
                  <summary>技术详情</summary>
                  <code className="selectable">{error}</code>
                </details>
              )}
              {explained.openSettings && (
                <button type="button" className="m-primary" onClick={onOpenSettings}>
                  去设置修改连接密码
                </button>
              )}
              {!blockedByDefaultPassword && (
                <button
                  type="button"
                  className={explained.openSettings ? "m-secondary" : "m-primary"}
                  onClick={reconnect}
                >
                  重新连接
                </button>
              )}
              <button type="button" className="m-secondary" onClick={onClose}>
                返回
              </button>
            </div>
          ) : (
            <div className="m-files-card">
              <span className="m-spinner" />
              <h2>正在连接 {device.name}</h2>
              <p>正在建立文件传输连接…</p>
              <button type="button" className="m-secondary" onClick={onClose}>
                取消
              </button>
            </div>
          )}
        </main>
      ) : (
        <>
          {!route && explained && (
            <div className="m-files-disconnect-bar" role="alert">
              <div>
                <strong>{explained.title}</strong>
                <p>{explained.detail}</p>
              </div>
              <div className="m-files-disconnect-ops">
                {explained.openSettings ? (
                  <button type="button" className="m-go" onClick={onOpenSettings}>
                    去设置
                  </button>
                ) : (
                  <button type="button" className="m-go" onClick={reconnect}>
                    重连
                  </button>
                )}
              </div>
            </div>
          )}
          {!wide && (
            <div className="m-files-mobile-bar">
              {uploadButtons}
            </div>
          )}
          <div className={wide ? "m-files-body wide" : "m-files-body"}>
            {wide ? (
              <>
                {renderBrowserPanel()}
                {renderTransfersPanel()}
              </>
            ) : (
              <>
                {(tasks.length > 0 || picking || pickErrors.length > 0) && renderTransfersPanel()}
                {renderBrowserPanel()}
              </>
            )}
          </div>
        </>
      )}

      {confirmLeave && (
        <Sheet label="停止传输并离开" onClose={() => setConfirmLeave(false)}>
          <div className="m-connect">
            <span className="m-connect-icon failed">
              <AlertTriangle />
            </span>
            <h2>停止传输并离开？</h2>
            <p>还有 {activeCount} 个文件正在传输，离开页面会立即取消它们。</p>
          </div>
          <button
            type="button"
            className="m-primary m-danger-fill"
            onClick={() => {
              setConfirmLeave(false);
              onClose();
            }}
          >
            停止并离开
          </button>
          <button
            type="button"
            className="m-secondary"
            onClick={() => setConfirmLeave(false)}
          >
            继续传输
          </button>
        </Sheet>
      )}
    </div>
  );
}
