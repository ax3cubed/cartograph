// SRV-22: the Claude Code marketplace and plugin manifests parse, name what they must, and carry the
// crate version, so a release tag pins what users install.
import { readFileSync } from "node:fs";

const read = (p) => JSON.parse(readFileSync(new URL(`../${p}`, import.meta.url), "utf8"));
const fail = (msg) => {
  console.error(`check-plugin: ${msg}`);
  process.exit(1);
};
const crate = /\[workspace\.package\][^[]*?version\s*=\s*"([^"]+)"/s.exec(
  readFileSync(new URL("../Cargo.toml", import.meta.url), "utf8"),
)?.[1];
if (!crate) fail("no [workspace.package] version in Cargo.toml");

const market = read(".claude-plugin/marketplace.json");
const plugin = read("plugins/cartoline/.claude-plugin/plugin.json");
const mcp = read("plugins/cartoline/.mcp.json");
const hooks = read("plugins/cartoline/hooks/hooks.json");
const skill = readFileSync(new URL("../plugins/cartoline/skills/cartoline/SKILL.md", import.meta.url), "utf8");

const entry = market.plugins?.find((p) => p.name === "cartoline");
if (typeof market.name !== "string" || !market.owner?.name) fail("marketplace.json needs name and owner.name");
if (!entry || entry.source !== "./plugins/cartoline") fail("marketplace.json must list cartoline at ./plugins/cartoline");
if (plugin.name !== "cartoline") fail("plugin.json name must be cartoline");
for (const [where, v] of [["plugin.json", plugin.version], ["marketplace.json", entry.version]]) {
  if (v !== crate) fail(`${where} version ${v} isn't the crate version ${crate}`);
}
const server = mcp.mcpServers?.cartoline;
if (server?.command !== "cartoline" || JSON.stringify(server.args) !== '["mcp"]') fail(".mcp.json must run `cartoline mcp`");
const start = hooks.hooks?.SessionStart?.flatMap((h) => h.hooks ?? []) ?? [];
if (!start.some((h) => h.type === "command" && /cartoline status --line/.test(h.command) && /exit 0$/.test(h.command))) {
  fail("hooks.json needs a SessionStart command running `cartoline status --line` that always exits 0");
}
if (!/^---\nname: cartoline\ndescription: .+\n---\n/.test(skill)) fail("SKILL.md needs name and description front matter");
console.log(`check-plugin: ok (version ${crate})`);
