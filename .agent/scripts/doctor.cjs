// Read-only checks. No installation, network calls or environment dumps.
const { spawnSync } = require("node:child_process");
const { existsSync } = require("node:fs");
const { resolve } = require("node:path");
const root = resolve(__dirname, "../..");
function check(label, ok) {
  console.log(ok ? "[OK]" : "[缺少]", label);
  if (!ok) process.exitCode = 1;
}
const [major, minor] = process.versions.node.split(".").map(Number);
check("Node.js >= 22.18 (当前 " + process.version + ")", major > 22 || major === 22 && minor >= 18);
for (const file of ["node_modules/typescript/bin/tsc", "node_modules/vite/bin/vite.js", "src-tauri/resources/7za.exe"]) {
  check(file, existsSync(resolve(root, file)));
}
for (const tool of ["cargo", "rustc"]) {
  const result = spawnSync(tool, ["--version"], { encoding: "utf8", windowsHide: true });
  check(result.stdout?.trim() || tool, result.status === 0);
}
if (process.platform === "win32") {
  for (const tool of ["cl.exe", "link.exe", "rc.exe"]) {
    const available = spawnSync("where.exe", [tool], { windowsHide: true }).status === 0;
    check(tool + " 在 PATH 中（可从 VS 开发者终端重试）", available);
  }
}
