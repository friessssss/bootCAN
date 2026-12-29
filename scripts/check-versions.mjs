// Checks that every file names the same version. With a release tag, also that
// everything a release needs is there, before anything is built.
//
// Usage: node scripts/check-versions.mjs [tag]

import { existsSync, readFileSync, realpathSync } from "node:fs";
import { parsePublicKey, whatsNew } from "./latest-json.mjs";

// The MSI installer for Windows takes nothing but one number after a hyphen.
const TAG = /^v\d+\.\d+\.\d+(?:-(0|[1-9]\d*))?$/;
const MAX_PRERELEASE = 65535;

function isReleaseTag(tag) {
  const match = TAG.exec(tag);
  return match !== null && Number(match[1] ?? 0) <= MAX_PRERELEASE;
}

/** The version in the [package] section. */
function cargoVersion(cargoToml) {
  const section = cargoToml.split(/^\[/m).find((part) => part.startsWith("package]"));
  return section?.match(/^version\s*=\s*"([^"]*)"/m)?.[1];
}

/**
 * What is wrong with the versions in these files, given as text. They have to
 * match the tag, or package.json if there is no tag.
 */
export function checkVersions({ tag, packageJson, cargoToml, tauriConf }) {
  if (tag !== undefined && !isReleaseTag(tag)) {
    return [`${JSON.stringify(tag)} is not a release tag like v0.4.0 or, for a pre-release, v0.5.0-1`];
  }
  const versions = {
    "package.json": JSON.parse(packageJson).version,
    "src-tauri/Cargo.toml": cargoVersion(cargoToml),
    "src-tauri/tauri.conf.json": JSON.parse(tauriConf).version,
  };
  const expected = tag?.slice(1) ?? versions["package.json"];
  return Object.entries(versions).flatMap(([file, version]) => {
    if (!version) return [`${file} has no version`];
    return version === expected ? [] : [`${file} has version ${version}, not ${expected}`];
  });
}

/** What else a release needs. */
function checkRelease(tag, tauriConf) {
  const problems = [];
  const pubkey = JSON.parse(tauriConf).plugins?.updater?.pubkey;
  const setting = "plugins.updater.pubkey in src-tauri/tauri.conf.json";
  if (!pubkey) {
    problems.push(`${setting} is empty. Without the public key, installed copies can't update.`);
  } else if (!parsePublicKey(pubkey)) {
    problems.push(`${setting} is not a public key made by \`tauri signer generate\``);
  }
  const notes = `release-notes/${tag.slice(1)}.md`;
  if (!existsSync(notes)) problems.push(`${notes} is missing`);
  else if (!whatsNew(readFileSync(notes, "utf8"))) {
    problems.push(`${notes} has no "## What's new" section, which the update dialog shows`);
  }
  return problems;
}

function main([tag]) {
  const tauriConf = readFileSync("src-tauri/tauri.conf.json", "utf8");
  const problems = checkVersions({
    tag,
    packageJson: readFileSync("package.json", "utf8"),
    cargoToml: readFileSync("src-tauri/Cargo.toml", "utf8"),
    tauriConf,
  });
  if (tag !== undefined && isReleaseTag(tag)) problems.push(...checkRelease(tag, tauriConf));
  for (const problem of problems) console.error(problem);
  if (problems.length > 0) process.exitCode = 1;
  else console.log(tag === undefined ? "The versions match." : `Ready to release ${tag}.`);
}

if (process.argv[1] && import.meta.filename === realpathSync(process.argv[1])) {
  main(process.argv.slice(2));
}
