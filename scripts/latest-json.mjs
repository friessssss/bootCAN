// Checks the signed files of a release and writes latest.json, which installed
// copies of bootCAN read to find updates.
//
// Usage: TAG=v0.4.0 node scripts/latest-json.mjs <folder with the release files> <output file>

import { createHash, createPublicKey, verify } from "node:crypto";
import { readFileSync, readdirSync, realpathSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const DOWNLOADS = "https://github.com/friessssss/bootCAN/releases/download";

/** The file for each kind of installed copy, as tauri-action v0.6.2 names it. */
function updateFiles(version) {
  const nsis = `bootCAN_${version}_x64-setup.exe`;
  return {
    "darwin-aarch64": "bootCAN_aarch64.app.tar.gz",
    "windows-x86_64-nsis": nsis,
    "windows-x86_64-msi": `bootCAN_${version}_x64_en-US.msi`,
    // For a copy that doesn't know which installer it came from
    "windows-x86_64": nsis,
  };
}

/** Null if it isn't exactly base64. The app is just as strict. */
function decodeBase64(text) {
  const bytes = Buffer.from(text, "base64");
  return bytes.toString("base64") === text ? bytes : null;
}

/** The lines of a minisign file, which Tauri wraps in base64 once more. */
function minisignLines(text) {
  return (decodeBase64(text)?.toString() ?? "").split(/\r?\n/);
}

/** `{ id, key }`, or null if this isn't a public key made by the Tauri CLI. */
export function parsePublicKey(pubkey) {
  const bytes = decodeBase64(minisignLines(pubkey)[1] ?? "");
  if (bytes?.length !== 42 || bytes.toString("latin1", 0, 2) !== "Ed") return null;
  const x = bytes.subarray(10).toString("base64url");
  return {
    id: bytes.subarray(2, 10),
    key: createPublicKey({ key: { kty: "OKP", crv: "Ed25519", x }, format: "jwk" }),
  };
}

/** Null if this isn't a signature made by the Tauri CLI. */
function parseSignature(sig) {
  const [, first = "", comment = "", second = ""] = minisignLines(sig);
  const bytes = decodeBase64(first);
  const commentSignature = decodeBase64(second);
  // "ED" means that the BLAKE2b hash of the file is signed, not the file.
  if (bytes?.length !== 74 || bytes.toString("latin1", 0, 2) !== "ED") return null;
  if (commentSignature?.length !== 64 || !comment.startsWith("trusted comment: ")) return null;
  return {
    id: bytes.subarray(2, 10),
    signature: bytes.subarray(10),
    comment: comment.slice("trusted comment: ".length),
    commentSignature,
  };
}

/** Whether `sig` is a signature of `file`, and of its own comment, by `pubkey`. */
export function verifySignature(file, sig, pubkey) {
  const publicKey = parsePublicKey(pubkey);
  const parsed = parseSignature(sig);
  if (!publicKey || !parsed || !publicKey.id.equals(parsed.id)) return false;
  const hash = createHash("blake2b512").update(file).digest();
  const signedComment = Buffer.concat([parsed.signature, Buffer.from(parsed.comment)]);
  return (
    verify(null, hash, publicKey.key, parsed.signature) &&
    verify(null, signedComment, publicKey.key, parsed.commentSignature)
  );
}

/**
 * The app version that the Tauri CLI put into the signature, or null. Only
 * means something once `verifySignature` has accepted the signature.
 */
export function signedVersion(sig) {
  const fields = parseSignature(sig)?.comment.split("\t") ?? [];
  const field = fields.find((field) => field.startsWith("version:"));
  return field?.slice("version:".length) ?? null;
}

/** What is wrong with the signatures. `assets` maps file names to contents. */
export function checkSignatures({ tag, assets, pubkey }) {
  const version = tag.slice(1);
  const problems = [];
  for (const [sigName, sigBytes] of assets) {
    if (!sigName.endsWith(".sig")) continue;
    const name = sigName.slice(0, -".sig".length);
    const sig = sigBytes.toString();
    if (!assets.has(name)) {
      problems.push(`${sigName} is there, but ${name} is missing`);
    } else if (!verifySignature(assets.get(name), sig, pubkey)) {
      problems.push(`${sigName} is not a signature of ${name} by the app's update key`);
    } else if (signedVersion(sig) !== version) {
      // The app has requireSignedVersion on, so it would refuse this file.
      problems.push(`${sigName} is for version ${signedVersion(sig) ?? "(none)"}, not ${version}`);
    }
  }
  return problems;
}

/** Throws if a file or its signature is missing from `assets`. */
export function buildLatestJson({ tag, notes, pubDate, assets }) {
  const version = tag.slice(1);
  const contents = (name) => {
    if (!assets.has(name)) throw new Error(`${name} is missing from the release`);
    return assets.get(name);
  };
  const platforms = {};
  for (const [platform, name] of Object.entries(updateFiles(version))) {
    contents(name);
    platforms[platform] = {
      signature: contents(`${name}.sig`).toString(),
      url: `${DOWNLOADS}/${tag}/${name}`,
    };
  }
  return { version, notes, pub_date: pubDate, platforms };
}

/** The part of the release notes that the update dialog shows, or null. */
export function whatsNew(notes) {
  const sections = notes.replaceAll("\r\n", "\n").split(/^## /m);
  const section = sections.find((part) => part.startsWith("What's new\n"));
  return section?.slice("What's new\n".length).trim() || null;
}

function main([folder, output]) {
  const tag = process.env.TAG;
  const { pubkey } = JSON.parse(readFileSync("src-tauri/tauri.conf.json", "utf8")).plugins.updater;
  const notes = whatsNew(readFileSync(`release-notes/${tag.slice(1)}.md`, "utf8"));
  const assets = new Map(
    readdirSync(folder).map((name) => [name, readFileSync(join(folder, name))])
  );
  const problems = checkSignatures({ tag, assets, pubkey });
  if (problems.length > 0) throw new Error(problems.join("\n"));
  const latest = buildLatestJson({ tag, notes, pubDate: new Date().toISOString(), assets });
  writeFileSync(output, JSON.stringify(latest, null, 2));
  console.log(`Signatures are valid. Wrote ${output} for ${tag}.`);
}

if (process.argv[1] && import.meta.filename === realpathSync(process.argv[1])) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
