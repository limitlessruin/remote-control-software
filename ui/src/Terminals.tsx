import { useEffect, useRef, useState } from "react";
import { ArrowLeft, Plus, SquareTerminal } from "lucide-react";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import { nextId, send, useToolEvents } from "./toolBridge";

interface Shell {
  id: number;
  name: string;
  created: string;
  ended?: string;
}

function Console({ shell, visible, back }: { shell: Shell; visible: boolean; back: () => void }) {
  const screen = useRef<HTMLDivElement>(null);
  const terminal = useRef<Terminal>();
  const id = shell.id;
  useEffect(() => {
    const term = new Terminal({
      fontFamily: "Menlo, Consolas, monospace",
      fontSize: 14,
      cursorBlink: true,
      theme: { background: "#1d1e21", foreground: "#eee", cursor: "#9cc9ff" },
      scrollback: 3000,
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(screen.current!);
    terminal.current = term;
    term.onData((data) => send("input", { id, data }));
    term.onResize(({ cols, rows }) => send("resize", { id, cols, rows }));
    const observer = new ResizeObserver(() => {
      if (screen.current?.clientWidth) fit.fit();
    });
    observer.observe(screen.current!);
    return () => {
      observer.disconnect();
      term.dispose();
    };
  }, [id]);
  useEffect(() => {
    if (visible) terminal.current?.focus();
  }, [visible]);
  useEffect(() => {
    if (terminal.current) terminal.current.options.disableStdin = Boolean(shell.ended);
  }, [shell.ended]);
  useToolEvents((event) => {
    if (event.type === "output" && event.id === id) {
      terminal.current?.write(Uint8Array.from(atob(event.data), (c) => c.charCodeAt(0)));
    }
  });
  return (
    <div className="tool-console" hidden={!visible}>
      <div className="tool-bar">
        <button onClick={back}>
          <ArrowLeft size={14} />
          会话列表
        </button>
        <strong>{shell.name}</strong>
        <small>{shell.ended}</small>
      </div>
      <div ref={screen} className="tool-screen" />
    </div>
  );
}

export function Terminals({ hidden }: { hidden: boolean }) {
  const [shells, setShells] = useState<Shell[]>([]);
  const [active, setActive] = useState<number>();
  const number = useRef(0);
  useToolEvents((e) => {
    if (e.type === "end")
      setShells((list) =>
        list.map((s) => (s.id === e.id ? { ...s, ended: e.error || "会话已结束" } : s)),
      );
  });
  const create = () => {
    const id = nextId();
    const shell = { id, name: "session" + ++number.current, created: new Date().toLocaleString() };
    setShells((list) => [...list, shell]);
    setActive(id);
    send("terminal", { id });
  };
  return (
    <section hidden={hidden} className="tool-page">
      <div className="tool-panel sessions" hidden={active !== undefined}>
        <div className="tool-bar">
          <strong>终端会话</strong>
          <button onClick={create}>
            <Plus size={14} />
            创建会话
          </button>
        </div>
        <div className="tool-scroll">
          {!shells.length && (
            <div className="tool-empty">
              <SquareTerminal size={42} strokeWidth={1.4} />
              暂无终端会话<button onClick={create}>创建会话</button>
            </div>
          )}
          {shells.map((shell) => (
            <div className="shell-row" key={shell.id}>
              <div>
                <strong>{shell.name}</strong>
                <small>
                  {shell.created} · {shell.ended || "运行中"}
                </small>
              </div>
              <button onClick={() => setActive(shell.id)}>
                {shell.ended ? "查看输出" : "打开终端"}
              </button>
              <button
                onClick={() => {
                  if (!shell.ended) send("stop", { id: shell.id });
                  setShells((list) => list.filter((s) => s.id !== shell.id));
                }}
              >
                {shell.ended ? "移除" : "结束会话"}
              </button>
            </div>
          ))}
        </div>
      </div>
      {shells.map((shell) => (
        <Console
          key={shell.id}
          shell={shell}
          visible={!hidden && active === shell.id}
          back={() => setActive(undefined)}
        />
      ))}
    </section>
  );
}
