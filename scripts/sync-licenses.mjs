#!/usr/bin/env node
/**
 * Generates apps/symphony-app/src/data/licenses.generated.ts from:
 *   - Repo root LICENSE-MIT and LICENSE-APACHE (Symphony's own dual license)
 *   - Bundled native components (third_party/llama.cpp, bundled SQLite)
 *   - Direct workspace Rust dependencies (via `cargo metadata --locked`)
 *   - Direct frontend runtime dependencies (apps/symphony-app/package.json)
 *
 * Run from repo root:
 *   node scripts/sync-licenses.mjs
 */

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "..");
const APP_DIR = path.join(REPO_ROOT, "apps", "symphony-app");
const OUT_FILE = path.join(APP_DIR, "src", "data", "licenses.generated.ts");

const LICENSE_FILE_CANDIDATES = [
  "LICENSE",
  "LICENSE.txt",
  "LICENSE.md",
  "LICENSE-MIT",
  "LICENSE-APACHE",
  "LICENCE",
  "LICENCE.txt",
  "COPYING",
];

function readTextIfExists(filePath) {
  try {
    return fs.readFileSync(filePath, "utf8").trim();
  } catch {
    return null;
  }
}

function findLicenseTextInDir(dirPath) {
  if (!dirPath || !fs.existsSync(dirPath)) return null;
  for (const name of LICENSE_FILE_CANDIDATES) {
    const candidate = path.join(dirPath, name);
    if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) {
      const text = readTextIfExists(candidate);
      if (text) return text;
    }
  }
  return null;
}

function normalizeRepoUrl(raw) {
  if (!raw) return null;
  let url = typeof raw === "string" ? raw : raw.url || "";
  url = url.trim();
  if (!url) return null;
  url = url.replace(/^git\+/, "").replace(/\.git$/, "");
  if (/^[a-zA-Z0-9_.-]+\/[a-zA-Z0-9_.-]+$/.test(url)) {
    url = `https://github.com/${url}`;
  }
  if (!/^https?:\/\//.test(url)) return null;
  return url;
}

function cleanAuthor(raw) {
  if (!raw) return null;
  if (typeof raw === "string") {
    return raw.replace(/\s*<[^>]+>/g, "").replace(/\s*\([^)]+\)/g, "").trim() || null;
  }
  if (typeof raw === "object" && raw.name) {
    return String(raw.name).trim() || null;
  }
  return null;
}

function formatAuthors(authors) {
  if (!Array.isArray(authors) || authors.length === 0) return null;
  const cleaned = authors.map(cleanAuthor).filter(Boolean);
  if (cleaned.length === 0) return null;
  if (cleaned.length <= 3) return cleaned.join(", ");
  return `${cleaned.slice(0, 2).join(", ")} + ${cleaned.length - 2} contributors`;
}

// Deduplicate full license texts by content so the bundle stays small.
const licenseTextPool = [];
const licenseTextIndex = new Map();
function internLicenseText(text) {
  if (!text) return null;
  const normalized = text.replace(/\r\n/g, "\n").trim();
  if (!normalized) return null;
  const existing = licenseTextIndex.get(normalized);
  if (existing !== undefined) return existing;
  const idx = licenseTextPool.length;
  licenseTextPool.push(normalized);
  licenseTextIndex.set(normalized, idx);
  return idx;
}

function collectOwnLicenses() {
  const mit = readTextIfExists(path.join(REPO_ROOT, "LICENSE-MIT"));
  const apache = readTextIfExists(path.join(REPO_ROOT, "LICENSE-APACHE"));
  if (!mit || !apache) {
    throw new Error("Expected LICENSE-MIT and LICENSE-APACHE in repo root.");
  }
  const pkgJson = JSON.parse(
    fs.readFileSync(path.join(APP_DIR, "package.json"), "utf8"),
  );
  return {
    name: "Symphony",
    version: pkgJson.version || "0.1.0",
    spdx: "MIT OR Apache-2.0",
    copyright: "Copyright (c) 2026 Symphony Contributors",
    mitTextIndex: internLicenseText(mit),
    apacheTextIndex: internLicenseText(apache),
  };
}

function collectBundledNative() {
  const llamaLicense = readTextIfExists(
    path.join(REPO_ROOT, "third_party", "llama.cpp", "LICENSE"),
  );
  return [
    {
      id: "native:llama.cpp",
      name: "llama.cpp",
      version: "bundled (third_party/llama.cpp)",
      category: "native",
      license: "MIT",
      author: "The ggml authors",
      description: "Local LLM inference engine (CPU, Metal, Vulkan, Android JNI).",
      repository: "https://github.com/ggml-org/llama.cpp",
      licenseTextIndex: internLicenseText(llamaLicense),
    },
    {
      id: "native:sqlite",
      name: "SQLite",
      version: "3.x (bundled via rusqlite)",
      category: "native",
      license: "blessing (Public Domain)",
      author: "SQLite Development Team",
      description: "Embedded relational database engine for local state persistence.",
      repository: "https://sqlite.org/copyright.html",
      licenseTextIndex: internLicenseText(
        "SQLite is in the Public Domain. All of the code and documentation in SQLite has been dedicated to the public domain by the authors.",
      ),
    },
  ];
}

function collectDirectRustCrates() {
  const raw = execFileSync(
    "cargo",
    ["metadata", "--format-version", "1", "--locked"],
    { cwd: REPO_ROOT, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
  );
  const meta = JSON.parse(raw);
  const wsMembers = new Set(meta.workspace_members || []);
  const pkgsById = new Map();
  const pkgsByName = new Map();

  for (const pkg of meta.packages || []) {
    pkgsById.set(pkg.id, pkg);
    if (pkg.source !== null) {
      const list = pkgsByName.get(pkg.name) || [];
      list.push(pkg);
      pkgsByName.set(pkg.name, list);
    }
  }

  const directNames = new Set();
  for (const pid of wsMembers) {
    const pkg = pkgsById.get(pid);
    if (!pkg) continue;
    for (const dep of pkg.dependencies || []) {
      if (dep.kind === null && pkgsByName.has(dep.name)) {
        directNames.add(dep.name);
      }
    }
  }
  // Explicitly include ring (selected TLS/crypto backend for rustls/rcgen)
  if (pkgsByName.has("ring")) {
    directNames.add("ring");
  }

  const entries = [];
  for (const name of Array.from(directNames).sort()) {
    const candidates = pkgsByName.get(name) || [];
    candidates.sort((a, b) => a.version.localeCompare(b.version));
    const pkg = candidates[candidates.length - 1];
    const manifestDir = pkg.manifest_path ? path.dirname(pkg.manifest_path) : null;
    const licenseText = findLicenseTextInDir(manifestDir);

    entries.push({
      id: `rust:${pkg.name}`,
      name: pkg.name,
      version: pkg.version,
      category: "rust",
      license: pkg.license || "See repository",
      author: formatAuthors(pkg.authors) || `${pkg.name} contributors`,
      description: pkg.description
        ? String(pkg.description).trim().split(/\r?\n/)[0]
        : null,
      repository: normalizeRepoUrl(pkg.repository || pkg.homepage),
      licenseTextIndex: internLicenseText(licenseText),
    });
  }

  return entries;
}

function collectDirectNpmPackages() {
  const pkgJson = JSON.parse(
    fs.readFileSync(path.join(APP_DIR, "package.json"), "utf8"),
  );
  const deps = Object.keys(pkgJson.dependencies || {}).sort();
  const entries = [];

  for (const depName of deps) {
    const pkgDir = path.join(APP_DIR, "node_modules", ...depName.split("/"));
    const metaPath = path.join(pkgDir, "package.json");
    if (!fs.existsSync(metaPath)) continue;
    const pkg = JSON.parse(fs.readFileSync(metaPath, "utf8"));
    const licenseText = findLicenseTextInDir(pkgDir);

    entries.push({
      id: `web:${pkg.name}`,
      name: pkg.name,
      version: pkg.version || pkgJson.dependencies[depName],
      category: "web",
      license:
        typeof pkg.license === "string"
          ? pkg.license
          : pkg.license?.type || "See repository",
      author:
        cleanAuthor(pkg.author) ||
        (pkg.name === "react" || pkg.name === "react-dom"
          ? "Meta Platforms, Inc. and affiliates"
          : pkg.name === "@tauri-apps/api"
            ? "Tauri Programme within The Commons Conservancy"
            : `${pkg.name} contributors`),
      description: pkg.description ? String(pkg.description).trim() : null,
      repository: normalizeRepoUrl(pkg.repository || pkg.homepage),
      licenseTextIndex: internLicenseText(licenseText),
    });
  }

  return entries;
}

function main() {
  const own = collectOwnLicenses();
  const attributions = [
    ...collectBundledNative(),
    ...collectDirectRustCrates(),
    ...collectDirectNpmPackages(),
  ];

  const payload = {
    own,
    attributions,
    licenseTexts: licenseTextPool,
  };

  const out = `// AUTO-GENERATED by scripts/sync-licenses.mjs — do not edit manually.
// Re-run \`node scripts/sync-licenses.mjs\` after changing workspace dependencies.

export type LicenseCategory = "native" | "rust" | "web";

export interface OwnLicenseInfo {
  name: string;
  version: string;
  spdx: string;
  copyright: string;
  mitTextIndex: number;
  apacheTextIndex: number;
}

export interface AttributionEntry {
  id: string;
  name: string;
  version: string;
  category: LicenseCategory;
  license: string;
  author: string;
  description: string | null;
  repository: string | null;
  licenseTextIndex: number | null;
}

export interface LicenseManifest {
  own: OwnLicenseInfo;
  attributions: AttributionEntry[];
  licenseTexts: string[];
}

export const LICENSE_MANIFEST: LicenseManifest = ${JSON.stringify(payload, null, 2)};
`;

  fs.mkdirSync(path.dirname(OUT_FILE), { recursive: true });
  fs.writeFileSync(OUT_FILE, out, "utf8");
  console.log(
    `Wrote ${path.relative(REPO_ROOT, OUT_FILE)} (${attributions.length} attributions, ${licenseTextPool.length} deduplicated license texts).`,
  );
}

main();
