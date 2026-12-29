import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { checkVersions } from "./check-versions.mjs";

const packageJson = (version) => JSON.stringify({ name: "bootcan", version });
const tauriConf = (version, pubkey = "") =>
  JSON.stringify({ version, plugins: { updater: { pubkey } } });
const cargoToml = (version) =>
  `[package]\nname = "bootcan"\nversion = "${version}"\n\n[dependencies]\nserde = { version = "1" }\n\n[dependencies.other]\nversion = "7.0.0"\n`;

const files = (npm, cargo = npm, tauri = npm) => ({
  packageJson: packageJson(npm),
  cargoToml: cargoToml(cargo),
  tauriConf: tauriConf(tauri),
});

describe("checkVersions", () => {
  it("accepts files that match each other and the tag", () => {
    expect(checkVersions({ tag: "v0.4.0", ...files("0.4.0") })).toEqual([]);
    expect(checkVersions({ tag: "v0.5.0-1", ...files("0.5.0-1") })).toEqual([]);
    expect(checkVersions({ tag: "v0.5.0-65535", ...files("0.5.0-65535") })).toEqual([]);
    expect(checkVersions(files("0.4.0"))).toEqual([]);
  });

  it("names each file that differs from the tag", () => {
    expect(checkVersions({ tag: "v0.4.0", ...files("0.4.0", "0.3.5", "0.3.4") })).toEqual([
      "src-tauri/Cargo.toml has version 0.3.5, not 0.4.0",
      "src-tauri/tauri.conf.json has version 0.3.4, not 0.4.0",
    ]);
    expect(checkVersions({ tag: "v0.4.0", ...files("0.3.5", "0.4.0", "0.4.0") })).toEqual([
      "package.json has version 0.3.5, not 0.4.0",
    ]);
  });

  it("compares with package.json when there is no tag", () => {
    expect(checkVersions(files("0.4.0", "0.4.0", "0.3.5"))).toEqual([
      "src-tauri/tauri.conf.json has version 0.3.5, not 0.4.0",
    ]);
  });

  it("only reads the version of the package itself from Cargo.toml", () => {
    const problems = checkVersions({
      ...files("7.0.0"),
      cargoToml: '[package]\nname = "bootcan"\n\n[dependencies.other]\nversion = "7.0.0"\n',
    });
    expect(problems).toEqual(["src-tauri/Cargo.toml has no version"]);
  });

  it("reads files with Windows line endings", () => {
    const cargo = cargoToml("0.4.0").replaceAll("\n", "\r\n");
    expect(checkVersions({ ...files("0.4.0"), cargoToml: cargo })).toEqual([]);
  });

  // The Windows MSI installer only takes a single number up to 65535 after the
  // hyphen, and would fail long after the release was started.
  const notForMsi = ["v0.5.0-beta.1", "v0.5.0-alpha", "v0.5.0-1.2", "v0.5.0-65536", "v0.5.0-01"];
  it.each(["", "0.4.0", "v0.4", "main", "v0.4.0\nx=1", "v0.4.0;id", "v0.5.0-", ...notForMsi])(
    "refuses the tag %j",
    (tag) => {
      expect(checkVersions({ tag, ...files("0.4.0") })).toEqual([
        expect.stringContaining("is not a release tag"),
      ]);
    }
  );
});

describe("the command", () => {
  // The example key from the documentation of the minisign-verify crate
  const PUBLIC_KEY = Buffer.from(
    "untrusted comment: minisign public key E7620F1842B4E81F\n" +
      "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3\n"
  ).toString("base64");
  const script = fileURLToPath(new URL("./check-versions.mjs", import.meta.url));
  let folder;

  beforeEach(() => {
    folder = mkdtempSync(join(tmpdir(), "bootcan-versions-"));
    mkdirSync(join(folder, "src-tauri"));
    mkdirSync(join(folder, "release-notes"));
    write("package.json", packageJson("0.4.0"));
    write("src-tauri/Cargo.toml", cargoToml("0.4.0"));
    write("src-tauri/tauri.conf.json", tauriConf("0.4.0", PUBLIC_KEY));
    write("release-notes/0.4.0.md", "## What's new\n\n- Things\n");
  });
  afterEach(() => rmSync(folder, { recursive: true, force: true }));

  const write = (name, text) => writeFileSync(join(folder, name), text);
  const run = (...args) =>
    spawnSync(process.execPath, [script, ...args], { cwd: folder, encoding: "utf8" });

  it("passes a release that is ready", () => {
    const result = run("v0.4.0");
    expect(result.stderr).toBe("");
    expect(result.status).toBe(0);
  });

  it("without a tag needs neither the public key nor release notes", () => {
    write("src-tauri/tauri.conf.json", tauriConf("0.4.0"));
    rmSync(join(folder, "release-notes"), { recursive: true });
    expect(run().status).toBe(0);
  });

  it("without a tag still fails if the versions differ", () => {
    write("package.json", packageJson("0.3.5"));
    const result = run();
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("src-tauri/Cargo.toml has version 0.4.0, not 0.3.5");
  });

  it("does not take an empty tag for no tag", () => {
    expect(run("").status).toBe(1);
  });

  it("refuses a release without a public key", () => {
    write("src-tauri/tauri.conf.json", tauriConf("0.4.0"));
    const result = run("v0.4.0");
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("plugins.updater.pubkey in src-tauri/tauri.conf.json is empty");
  });

  it("refuses something else in place of the public key, without printing it", () => {
    write("src-tauri/tauri.conf.json", tauriConf("0.4.0", "c2VjcmV0"));
    const result = run("v0.4.0");
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("is not a public key made by `tauri signer generate`");
    expect(result.stderr).not.toContain("c2VjcmV0");
  });

  it("refuses a release without notes, or without the part for the update dialog", () => {
    write("release-notes/0.4.0.md", "Just text\n");
    expect(run("v0.4.0").stderr).toContain('release-notes/0.4.0.md has no "## What\'s new" section');
    rmSync(join(folder, "release-notes/0.4.0.md"));
    const result = run("v0.4.0");
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("release-notes/0.4.0.md is missing");
  });
});
