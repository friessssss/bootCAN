import { spawnSync } from "node:child_process";
import { createHash, generateKeyPairSync, randomBytes, sign } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import {
  buildLatestJson,
  checkSignatures,
  signedVersion,
  verifySignature,
  whatsNew,
} from "./latest-json.mjs";

const base64 = (...parts) =>
  Buffer.concat(parts.map((part) => Buffer.from(part))).toString("base64");

/** THROWAWAY TEST KEY, made up for each run. It never signs a release. */
function throwawayKey() {
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  const id = randomBytes(8);
  const raw = Buffer.from(publicKey.export({ format: "jwk" }).x, "base64url");
  return {
    id,
    privateKey,
    pubkey: base64(`untrusted comment: throwaway test key\n${base64("Ed", id, raw)}\n`),
  };
}

/** Signs like the Tauri CLI. */
function signFile(key, file, comment = "timestamp:1\tfile:x\tversion:0.4.0", algorithm = "ED") {
  const hash = algorithm === "ED" ? createHash("blake2b512").update(file).digest() : file;
  const signature = sign(null, hash, key.privateKey);
  const global = sign(null, Buffer.concat([signature, Buffer.from(comment)]), key.privateKey);
  return base64(
    `untrusted comment: throwaway\n${base64(algorithm, key.id, signature)}\n` +
      `trusted comment: ${comment}\n${base64(global)}\n`
  );
}

const editSignature = (sig, edit) => base64(edit(Buffer.from(sig, "base64").toString()));

const MAC = "bootCAN_aarch64.app.tar.gz";
const NSIS = "bootCAN_0.4.0_x64-setup.exe";
const MSI = "bootCAN_0.4.0_x64_en-US.msi";
const DOWNLOADS = "https://github.com/friessssss/bootCAN/releases/download/v0.4.0/";

const key = throwawayKey();
const file = Buffer.from("the update");

function signedAssets(comment) {
  const assets = new Map([["bootCAN_0.4.0_aarch64.dmg", Buffer.from("not signed")]]);
  for (const name of [MAC, NSIS, MSI]) {
    const contents = Buffer.from(`contents of ${name}`);
    assets.set(name, contents);
    assets.set(`${name}.sig`, Buffer.from(signFile(key, contents, comment)));
  }
  return assets;
}

describe("verifySignature", () => {
  const sig = signFile(key, file);

  it("accepts a file signed with the key", () => {
    expect(verifySignature(file, sig, key.pubkey)).toBe(true);
  });

  it("rejects a changed file", () => {
    expect(verifySignature(Buffer.from("the updatE"), sig, key.pubkey)).toBe(false);
  });

  it("rejects a different key, even with the same id", () => {
    const other = throwawayKey();
    expect(verifySignature(file, sig, other.pubkey)).toBe(false);
    expect(verifySignature(file, signFile({ ...other, id: key.id }, file), key.pubkey)).toBe(false);
  });

  it("rejects a signature that names another key", () => {
    const renamed = signFile({ ...key, id: randomBytes(8) }, file);
    expect(verifySignature(file, renamed, key.pubkey)).toBe(false);
  });

  it("rejects a changed trusted comment", () => {
    const changed = editSignature(sig, (text) => text.replace("version:0.4.0", "version:0.9.0"));
    expect(signedVersion(changed)).toBe("0.9.0");
    expect(verifySignature(file, changed, key.pubkey)).toBe(false);
  });

  it("rejects a signature of the file itself instead of its hash", () => {
    const comment = "timestamp:1\tfile:x\tversion:0.4.0";
    expect(verifySignature(file, signFile(key, file, comment, "Ed"), key.pubkey)).toBe(false);
  });

  it.each([
    ["empty", ""],
    ["not base64", "%%%"],
    ["followed by a line break", `${sig}\n`],
    ["other text", base64("hello")],
    ["cut off", sig.slice(0, sig.length / 2)],
    ["without its last line", editSignature(sig, (t) => t.split("\n").slice(0, 3).join("\n"))],
    ["with a short signature", editSignature(sig, (t) => t.replace(/\n.+\n/, "\nRUQ=\n"))],
  ])("rejects a signature that is %s", (_, malformed) => {
    expect(verifySignature(file, malformed, key.pubkey)).toBe(false);
  });

  it("rejects everything if the public key is empty or malformed", () => {
    expect(verifySignature(file, sig, "")).toBe(false);
    expect(verifySignature(file, sig, base64("hello"))).toBe(false);
  });
});

describe("checkSignatures", () => {
  const check = (assets) => checkSignatures({ tag: "v0.4.0", assets, pubkey: key.pubkey });

  it("accepts the files of a release", () => {
    expect(check(signedAssets())).toEqual([]);
  });

  it("names a file that doesn't match its signature", () => {
    const assets = signedAssets().set(NSIS, Buffer.from("changed"));
    expect(check(assets)).toEqual([expect.stringContaining(`${NSIS}.sig`)]);
  });

  it("names a file that was signed for another version, or for none", () => {
    const old = check(signedAssets("timestamp:1\tfile:x\tversion:0.3.5"));
    expect(old).toHaveLength(3);
    expect(old[0]).toBe(`${MAC}.sig is for version 0.3.5, not 0.4.0`);
    expect(check(signedAssets("timestamp:1\tfile:app-version:0.4.0"))[0]).toBe(
      `${MAC}.sig is for version (none), not 0.4.0`
    );
  });

  it("names a signature whose file is missing", () => {
    const assets = signedAssets();
    assets.delete(MSI);
    expect(check(assets)).toEqual([`${MSI}.sig is there, but ${MSI} is missing`]);
  });
});

describe("buildLatestJson", () => {
  const build = (assets) =>
    buildLatestJson({
      tag: "v0.4.0",
      notes: "- Things",
      pubDate: "2027-01-02T03:04:05.000Z",
      assets,
    });

  it("has one entry for each kind of installed copy", () => {
    const assets = signedAssets();
    const latest = build(assets);
    const entry = (name) => ({
      signature: assets.get(`${name}.sig`).toString(),
      url: DOWNLOADS + name,
    });
    expect(latest).toEqual({
      version: "0.4.0",
      notes: "- Things",
      pub_date: "2027-01-02T03:04:05.000Z",
      platforms: {
        "darwin-aarch64": entry(MAC),
        "windows-x86_64-nsis": entry(NSIS),
        "windows-x86_64-msi": entry(MSI),
        "windows-x86_64": entry(NSIS),
      },
    });
  });

  it.each([MAC, NSIS, MSI].flatMap((name) => [name, `${name}.sig`]))(
    "throws if %s is missing",
    (name) => {
      const assets = signedAssets();
      assets.delete(name);
      expect(() => build(assets)).toThrow(`${name} is missing from the release`);
    }
  );
});

describe("whatsNew", () => {
  it("returns only that section", () => {
    const notes = "Intro\n\n## What's new\n\n- One\n- Two\n\n## Downloads\n\n- Mac\n";
    expect(whatsNew(notes)).toBe("- One\n- Two");
    expect(whatsNew(notes.replaceAll("\n", "\r\n"))).toBe("- One\n- Two");
    expect(whatsNew("## What's new\n- Last")).toBe("- Last");
  });

  it("returns null if the section is missing or empty", () => {
    expect(whatsNew("## Downloads\n- Mac")).toBeNull();
    expect(whatsNew("## What's new\n\n## Downloads\n- Mac")).toBeNull();
  });
});

describe("with files signed by the real Tauri CLI", () => {
  const tauri = createRequire(import.meta.url).resolve("@tauri-apps/cli/tauri.js");
  const script = fileURLToPath(new URL("./latest-json.mjs", import.meta.url));
  let folder;
  let pubkey;

  // Everything is in a temporary folder, including the home folder, so that no
  // real key can be read or replaced.
  function runTauri(...args) {
    const env = Object.fromEntries(
      Object.entries(process.env).filter(([name]) => !name.startsWith("TAURI_"))
    );
    const result = spawnSync(process.execPath, [tauri, "signer", ...args], {
      cwd: folder,
      encoding: "utf8",
      env: { ...env, HOME: folder, USERPROFILE: folder, CI: "true" },
    });
    // Without the output, which can contain the key
    if (result.status !== 0) throw new Error(`tauri signer ${args[0]} failed`);
  }

  function signAsset(name, ...args) {
    runTauri("sign", "-f", "throwaway.key", "-p", "throwaway", ...args, join("assets", name));
    return readFileSync(join(folder, "assets", `${name}.sig`), "utf8");
  }

  const run = () =>
    spawnSync(process.execPath, [script, "assets", "latest.json"], {
      cwd: folder,
      encoding: "utf8",
      env: { ...process.env, TAG: "v0.4.0" },
    });

  beforeAll(() => {
    folder = mkdtempSync(join(tmpdir(), "bootcan-throwaway-key-"));
    for (const name of ["assets", "src-tauri", "release-notes"]) mkdirSync(join(folder, name));
    runTauri("generate", "--ci", "-p", "throwaway", "-w", join(folder, "throwaway.key"));
    pubkey = readFileSync(join(folder, "throwaway.key.pub"), "utf8");
    writeFileSync(
      join(folder, "src-tauri/tauri.conf.json"),
      JSON.stringify({ plugins: { updater: { pubkey } } })
    );
    writeFileSync(join(folder, "release-notes/0.4.0.md"), "## What's new\n- Things\n\n## More\n");
    for (const name of [MAC, NSIS, MSI]) {
      writeFileSync(join(folder, "assets", name), randomBytes(1000));
      signAsset(name, "--app-version", "0.4.0");
    }
  }, 60_000);
  afterAll(() => rmSync(folder, { recursive: true, force: true }));

  it("verifies them and reads the version", () => {
    const contents = readFileSync(join(folder, "assets", MAC));
    const sig = readFileSync(join(folder, "assets", `${MAC}.sig`), "utf8");
    expect(verifySignature(contents, sig, pubkey)).toBe(true);
    expect(signedVersion(sig)).toBe("0.4.0");
    contents[0] ^= 1;
    expect(verifySignature(contents, sig, pubkey)).toBe(false);
    expect(verifySignature(contents, sig, key.pubkey)).toBe(false);
  });

  it("writes latest.json with the command", () => {
    const result = run();
    expect(result.stderr).toBe("");
    expect(result.status).toBe(0);
    const latest = JSON.parse(readFileSync(join(folder, "latest.json"), "utf8"));
    expect(latest.version).toBe("0.4.0");
    expect(latest.notes).toBe("- Things");
    expect(Object.keys(latest.platforms)).toHaveLength(4);
    rmSync(join(folder, "latest.json"));
  });

  it("writes nothing if one file was signed without a version", () => {
    expect(signedVersion(signAsset(MSI))).toBeNull();
    const result = run();
    expect(result.status).toBe(1);
    expect(result.stderr).toContain(`${MSI}.sig is for version (none), not 0.4.0`);
    expect(() => readFileSync(join(folder, "latest.json"))).toThrow("ENOENT");
  });
});
