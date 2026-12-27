import { useEffect, useState } from "react";
import { Scale, X } from "lucide-react";
import text from "../../THIRD_PARTY_LICENSES.txt?raw";

/** 设置页入口：显示随应用分发的第三方组件及其许可证全文 */
export function Licenses() {
  const [open, setOpen] = useState(false);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && setOpen(false);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open]);

  return (
    <>
      <button
        type="button"
        className="card compact"
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          cursor: "pointer",
          width: "100%",
        }}
        onClick={() => setOpen(true)}
      >
        <span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
          <Scale size={16} />
          <span>第三方软件许可</span>
        </span>
        <span style={{ color: "var(--text-muted)" }}>›</span>
      </button>

      {open && (
        <div className="modal-backdrop" onClick={() => setOpen(false)}>
          <div
            className="modal-card"
            role="dialog"
            aria-modal="true"
            aria-labelledby="licenses-title"
            style={{ width: "min(720px, 92vw)", maxWidth: "none" }}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="modal-header">
              <h3 className="modal-title" id="licenses-title">
                第三方软件许可
              </h3>
              <button
                type="button"
                className="modal-close"
                aria-label="关闭"
                onClick={() => setOpen(false)}
              >
                <X size={18} />
              </button>
            </div>
            <pre
              className="selectable"
              tabIndex={0}
              style={{
                margin: 0,
                height: "65vh",
                overflow: "auto",
                whiteSpace: "pre-wrap",
                overflowWrap: "anywhere",
                fontSize: 11,
                lineHeight: 1.5,
              }}
            >
              {text}
            </pre>
          </div>
        </div>
      )}
    </>
  );
}
