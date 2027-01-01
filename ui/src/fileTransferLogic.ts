import type { ToolEvent } from "./toolBridge";

export const DEFAULT_PASSWORD = "dev-secret";

export type TransferState =
  | "等待中"
  | "传输中"
  | "已暂停"
  | "取消中"
  | "已取消"
  | "已完成"
  | "失败";

export interface TransferTask {
  id: number;
  name: string;
  size: number;
  local: string;
  remote: string;
  upload: boolean;
  state: TransferState;
  bytes: number;
  error?: string;
}

export function formatSize(bytes: number): string {
  const i = Math.min(4, Math.floor(Math.log2(Math.max(bytes, 1)) / 10));
  return (bytes / 1024 ** i).toFixed(i ? 1 : 0) + " " + ["B", "KB", "MB", "GB", "TB"][i];
}

/** Joins a remote directory path with an entry name, handling Windows drive roots. */
export function childPath(basePath: string, name: string): string {
  if (/^[A-Z]:\\$/.test(name)) return name;
  const separator = basePath.includes("\\") ? "\\" : "/";
  return basePath.replace(/[\\/]$/, "") + separator + name;
}

export function folderDisplayName(path: string): string {
  if (!path) return "远端文件夹";
  if (path === "/" || /^[A-Z]:\\$/.test(path)) return path;
  const parts = path.replace(/[\\/]+$/, "").split(/[\\/]/);
  return parts[parts.length - 1] || path;
}

export const isFinished = (t: Pick<TransferTask, "state">) =>
  t.state === "已完成" || t.state === "已取消" || t.state === "失败";

export const isRunning = (t: Pick<TransferTask, "state">) =>
  !isFinished(t) && t.state !== "取消中" && t.state !== "已暂停";

export const canCancel = (t: Pick<TransferTask, "state">) =>
  !isFinished(t) && t.state !== "取消中";

export const isDefaultPassword = (token?: string | null) =>
  (token ?? "").trim() === DEFAULT_PASSWORD;

export const isDefaultPasswordError = (error?: string | null) =>
  Boolean(error && /默认连接密码|公开的默认/.test(error));

export const isNameConflictError = (error?: string | null) =>
  Boolean(error && /已存在同名文件/.test(error));

export interface ToolErrorExplanation {
  kind: "defaultPassword" | "toolsDisabled" | "wrongPassword" | "offline" | "timeout" | "disconnected" | "other";
  title: string;
  detail: string;
  openSettings?: boolean;
}

export function explainToolError(error: string, token?: string): ToolErrorExplanation {
  if (isDefaultPasswordError(error) || (!error && isDefaultPassword(token))) {
    return {
      kind: "defaultPassword",
      title: "不能使用默认连接密码传文件",
      detail: "为保护电脑安全，使用公开默认密码时无法传文件。请先在电脑和本机的「设置」中，将「连接密码」改为相同的新密码。",
      openSettings: true,
    };
  }
  if (/允许远程工具/.test(error)) {
    return {
      kind: "toolsDisabled",
      title: "对方未开启远程工具",
      detail: "请在电脑端 RCS 的「设置」中开启「允许远程工具」，然后再重试。",
    };
  }
  if (/密码不正确|wrongPassword|invalid token|unauthorized/i.test(error)) {
    return {
      kind: "wrongPassword",
      title: "连接密码不正确",
      detail: "请检查电脑和本机的「连接密码」是否一致。",
      openSettings: true,
    };
  }
  if (/不在线|offline/i.test(error)) {
    return {
      kind: "offline",
      title: "设备不在线",
      detail: "请确认电脑已打开 RCS 并开启「允许控制本机」。",
    };
  }
  if (/超时|timeout|timed out/i.test(error)) {
    return {
      kind: "timeout",
      title: "连接超时",
      detail: "对方没有及时响应，请检查网络并确认电脑未休眠。",
    };
  }
  if (/已断开|离开应用/.test(error)) {
    return {
      kind: "disconnected",
      title: "连接已断开",
      detail: error,
    };
  }
  return {
    kind: "other",
    title: "无法连接文件传输",
    detail: error || "请检查网络后重试。",
  };
}

/** Applies a tool event to the transfer list. Session errors fail all in-flight tasks immediately. */
export function applyToolEventToTasks(
  tasks: TransferTask[],
  event: ToolEvent,
): { tasks: TransferTask[]; completed?: TransferTask } {
  if (event.type === "error") {
    const reason = event.error || "与远端的连接已断开";
    return { tasks: interruptActiveTasks(tasks, reason) };
  }
  if (event.type !== "progress" && event.type !== "end") {
    return { tasks };
  }
  const existing = tasks.find((t) => t.id === event.id);
  if (!existing) return { tasks };

  let completed: TransferTask | undefined;
  const next = tasks.map((t) => {
    if (t.id !== event.id) return t;
    if (event.type === "progress") {
      return { ...t, bytes: event.bytes, state: isRunning(t) ? ("传输中" as const) : t.state };
    }
    if (event.error) {
      return { ...t, state: "失败" as const, error: event.error };
    }
    if (event.data === "cancelled") {
      return { ...t, state: "已取消" as const };
    }
    const done: TransferTask = { ...t, state: "已完成", bytes: t.size };
    completed = done;
    return done;
  });
  return { tasks: next, completed };
}

export function interruptActiveTasks(tasks: TransferTask[], reason: string): TransferTask[] {
  return tasks.map((t) => (isFinished(t) ? t : { ...t, state: "失败", error: reason }));
}
