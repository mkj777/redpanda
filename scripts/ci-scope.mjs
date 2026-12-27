import { spawnSync } from "node:child_process";

const [event, base, head] = process.argv.slice(2);
const range = event === "pull_request" ? `${base}...${head}` : `${base}..${head}`;
const diff = spawnSync("git", ["diff", "--name-only", "--no-renames", "-z", range, "--"], {
  encoding: "utf8",
});

// Missing history (for example the first push) runs every check.
const files = diff.status === 0 ? diff.stdout.split("\0").filter(Boolean) : [];
const shared = diff.status !== 0 || files.some((path) =>
  path.startsWith(".github/") ||
  ["scripts/check.sh", "scripts/check-copy.mjs", "scripts/ci-scope.mjs"].includes(path),
);
const isWebsite = (path) => path.startsWith("web/");

console.log(`app=${shared || files.some((path) => !isWebsite(path))}`);
console.log(`web=${shared || files.some(isWebsite)}`);
