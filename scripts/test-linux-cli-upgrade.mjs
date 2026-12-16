import { readFileSync, mkdtempSync, rmSync } from "node:fs";
import { join, resolve } from "node:path";
import { tmpdir } from "node:os";
import { createHash } from "node:crypto";
import { spawnSync } from "node:child_process";

// Exercise released Linux bytes through the client's real managed installer.
// Only public immutable downloads and a current-contract projection of captured Owner release content are used; no user PAT.
if (process.platform !== "linux" || process.arch !== "x64") throw new Error("Linux x64 runner required");
const root = resolve(import.meta.dirname, "..");
const fixture = join(root, "tests/fixtures/cli-upgrade");
const baseline = JSON.parse(readFileSync(join(fixture, "baseline.json"), "utf8"));
const listing = JSON.parse(readFileSync(join(fixture, "market-listing-v4.json"), "utf8"));
const current = JSON.parse(readFileSync(join(root, "tools/baijimu-cli/SOURCE.json"), "utf8"));
if (JSON.stringify(current.source) !== JSON.stringify(listing.frozenVersion.source)
    || current.listingId !== listing.listingId) throw new Error("Upgrade fixture differs from bundled release");
const directory = mkdtempSync(join(tmpdir(), "baijimu-linux-cli-upgrade-"));
try {
  for (const [name, artifacts] of [["previous", baseline.artifacts], ["current", listing.frozenVersion.content.manifest.artifacts]]) {
    const artifact = artifacts.find((item) => item.platform === process.platform && item.arch === "x86_64");
    if (!artifact) throw new Error(`Missing ${name} Linux artifact`);
    const archive = join(directory, `${name}.zip`);
    // Apply the fixture deadline to TCP/TLS setup as well as the body.
    // Node fetch otherwise gives up on connect after only ten seconds.
    const download = spawnSync("curl", [
      "--disable", "--silent", "--show-error", "--fail", "--proto", "=https",
      "--max-time", "120", "--output", archive,
      "--write-out", "%{http_code} dns=%{time_namelookup} tcp=%{time_connect} tls=%{time_appconnect} total=%{time_total}",
      "--url", artifact.source,
    ], { encoding: "utf8", timeout: 125_000 });
    if (download.error) throw download.error;
    console.log(`${name} Linux release HTTP ${download.stdout}`);
    if (download.status !== 0 || !download.stdout.startsWith("200 ")) {
      throw new Error(`${name} download failed: ${download.stderr || download.stdout}`);
    }
    const checksum = `sha256:${createHash("sha256").update(readFileSync(archive)).digest("hex")}`;
    if (checksum !== artifact.checksum) throw new Error(`${name} checksum mismatch`);
  }
  const result = spawnSync("cargo", ["test", "--locked", "--manifest-path", "src-tauri/Cargo.toml",
    "linux_cli_", "--", "--ignored", "--nocapture"], {
    cwd: root, stdio: "inherit", timeout: 20 * 60 * 1000,
    env: { ...process.env, BAIJIMU_CLI_UPGRADE_FIXTURE_DIR: directory }
  });
  if (result.status !== 0) throw result.error ?? new Error(`Linux CLI upgrade failed: ${result.status}`);
} finally {
  rmSync(directory, { recursive: true, force: true });
}
