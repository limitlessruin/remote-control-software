import { mkdirSync, readFileSync, writeFileSync } from "node:fs";

// Keep embedded xterm control characters as JS escapes in the single-file HTML.
const html = readFileSync("dist/index.html", "utf8")
  .replace(/\r+\n/g, "\n")
  .replace(/[\x01-\x08\x0e-\x1f]/g, (c) => "\\x" + c.charCodeAt(0).toString(16).padStart(2, "0"));
mkdirSync("../apple/Resources/WebUI", { recursive: true });
writeFileSync("dist/index.html", html);
writeFileSync("../apple/Resources/WebUI/index.html", html);
