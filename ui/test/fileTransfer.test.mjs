import assert from "node:assert/strict";
import test from "node:test";
import {
  applyToolEventToTasks,
  childPath,
  DEFAULT_PASSWORD,
  explainToolError,
  formatSize,
  interruptActiveTasks,
  isDefaultPassword,
  isNameConflictError,
} from "../src/fileTransferLogic.ts";

test("default password message explains changing 连接密码 on both devices", () => {
  assert.equal(isDefaultPassword(DEFAULT_PASSWORD), true);
  assert.equal(isDefaultPassword("my-private-pass"), false);

  const localBlock = explainToolError("", DEFAULT_PASSWORD);
  assert.equal(localBlock.kind, "defaultPassword");
  assert.equal(localBlock.openSettings, true);
  assert.match(localBlock.detail, /连接密码/);
  assert.match(localBlock.detail, /电脑/);
  assert.match(localBlock.detail, /本机/);

  const remoteRefusal = explainToolError(
    "远端还在用公开的默认连接密码，已拒绝使用远程工具。请在两台设备的 RCS 设置中换成相同的新密码",
    "other",
  );
  assert.equal(remoteRefusal.kind, "defaultPassword");
  assert.equal(remoteRefusal.openSettings, true);
  assert.match(remoteRefusal.detail, /连接密码/);
});

test("name conflicts fail clearly without silently succeeding", () => {
  const initial = [
    {
      id: 1,
      name: "report.pdf",
      size: 2048,
      local: "",
      remote: "/Users/me/Desktop",
      upload: true,
      state: "等待中",
      bytes: 0,
    },
    {
      id: 2,
      name: "photo.jpg",
      size: 4096,
      local: "",
      remote: "/Users/me/Desktop",
      upload: false,
      state: "传输中",
      bytes: 512,
    },
  ];

  const uploadConflict = applyToolEventToTasks(initial, {
    type: "end",
    id: 1,
    data: null,
    error: "远端: 已存在同名文件",
  });
  assert.equal(uploadConflict.completed, undefined);
  assert.equal(uploadConflict.tasks[0].state, "失败");
  assert.equal(isNameConflictError(uploadConflict.tasks[0].error), true);

  const downloadConflict = applyToolEventToTasks(uploadConflict.tasks, {
    type: "end",
    id: 2,
    data: null,
    error: "已存在同名文件",
  });
  assert.equal(downloadConflict.completed, undefined);
  assert.equal(downloadConflict.tasks[1].state, "失败");
  assert.equal(isNameConflictError(downloadConflict.tasks[1].error), true);
});

test("session errors and leaving the app fail in-flight tasks without touching completed ones", () => {
  const tasks = [
    {
      id: 1,
      name: "done.png",
      size: 100,
      local: "",
      remote: "/tmp",
      upload: false,
      state: "已完成",
      bytes: 100,
    },
    {
      id: 2,
      name: "big.mov",
      size: 10_000,
      local: "",
      remote: "/tmp",
      upload: true,
      state: "传输中",
      bytes: 3200,
    },
    {
      id: 3,
      name: "queued.zip",
      size: 5000,
      local: "",
      remote: "/tmp",
      upload: false,
      state: "等待中",
      bytes: 0,
    },
  ];

  const afterLeave = interruptActiveTasks(tasks, "离开应用后传输已中断");
  assert.equal(afterLeave[0].state, "已完成");
  assert.equal(afterLeave[1].state, "失败");
  assert.equal(afterLeave[1].error, "离开应用后传输已中断");
  assert.equal(afterLeave[2].state, "失败");

  const afterDisconnect = applyToolEventToTasks(tasks, {
    type: "error",
    error: "与远端的连接已断开",
  }).tasks;
  assert.equal(afterDisconnect[0].state, "已完成");
  assert.equal(afterDisconnect[1].state, "失败");
  assert.equal(afterDisconnect[1].error, "与远端的连接已断开");
});

test("childPath and formatSize handle Unix and Windows paths", () => {
  assert.equal(childPath("/Users/me", "Desktop"), "/Users/me/Desktop");
  assert.equal(childPath("/", "tmp"), "/tmp");
  assert.equal(childPath("C:\\Users\\rui", "Downloads"), "C:\\Users\\rui\\Downloads");
  assert.equal(childPath("此电脑", "D:\\"), "D:\\");
  assert.equal(formatSize(0), "0 B");
  assert.equal(formatSize(1536), "1.5 KB");
});
