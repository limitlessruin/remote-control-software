// Runs with `npm test`. Node removes the types from explain.ts by itself.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { explain, KINDS } from "../src/explain.ts";

const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
const chinese = /[\u4e00-\u9fff]/;

test("the core, the Apple app and the pages know the same kinds", () => {
  const rust = [...read("../../crates/rcs-net/src/failure.rs").matchAll(/Self::\w+ => "(\w+)"/g)].map((m) => m[1]);
  const swift = read("../../apple/Sources/RcsAppleCore/Client/Reconnect.swift")
    .match(/enum Kind: String, CaseIterable \{([\s\S]*?)\/\/\//)[1]
    .match(/\b(?!case\b)[a-z]\w+/g);
  assert.ok(rust.length >= 12);
  assert.deepEqual(Object.keys(KINDS).sort(), rust.sort());
  assert.deepEqual(swift.sort(), rust);
});

test("every kind has its own words, reported or in the text", () => {
  const raw = "some english text";
  const titles = new Set();
  for (const kind of Object.keys(KINDS)) {
    const { title, hint } = explain(raw, kind);
    assert.match(title, chinese);
    assert.match(hint, chinese);
    assert.ok(!`${title}${hint}`.includes(raw));
    assert.deepEqual(explain(`[${kind}] ${raw}`), { ...explain(raw, kind) });
    titles.add(title);
  }
  assert.equal(titles.size, Object.keys(KINDS).length);
});

test("details come from the text", () => {
  const title = (raw, kind) => explain(raw, kind).title;
  const locked = explain("host rejected session: 连接密码错误次数过多，请在 30 秒后再试", "lockedOut");
  assert.equal(locked.title, "连接密码错误次数过多");
  assert.match(locked.hint, /请在 30 秒后再试/);
  assert.equal(title("relay rejected: 中继密码错误次数过多，请在 2 分钟后再试", "lockedOut"), "中继密码错误次数过多");
  assert.equal(title("connect to host 1.2.3.4:5: timed out", "interrupted"), "连接超时");
  assert.equal(title("invalid socket address 'x'", "unknown"), "地址格式不正确");
  assert.equal(title("无效的地址格式 'x'（应为 IP:端口）", "unknown"), "地址格式不正确");
  assert.equal(title("connect to public relay server timed out", "interrupted"), "连不上中继服务器");
});

test("texts without a kind still work", () => {
  for (const [raw, kind] of [
    ["host rejected session: invalid protocol version or token", "wrongPassword"],
    ["relay rejected connection to 'x': invalid token", "wrongRelayPassword"],
    ["relay rejected connection to 'x': device 'x' is offline", "offline"],
    ["host identity not verified: …", "hostNotVerified"],
    ["Disconnected: session ended", "gaveUp"],
  ]) {
    assert.deepEqual(explain(raw), KINDS[kind], raw);
    assert.deepEqual(explain(raw, "unknown"), KINDS[kind], raw);
  }
  for (const raw of ["", "[", "[::1]:5 refused", "[toString] x", "[somethingNew] x"]) assert.equal(explain(raw).title, "连接失败");
  assert.equal(explain("x", "somethingNew").title, "连接失败");
});
