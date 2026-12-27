// Lighthouse on the built page, as a phone: the middle of three runs has to reach these scores.
import { chromium } from "@playwright/test";
import lighthouse from "lighthouse";
import { build, preview } from "vite";

const WANTED = { performance: 90, accessibility: 100, "best-practices": 95, seo: 100 };
const PORT = 9333;

await build({ logLevel: "warn" });
const server = await preview({ preview: { port: 4174, strictPort: true } });
const chrome = await chromium.launch({ headless: true, args: [`--remote-debugging-port=${PORT}`] });
let failed = false;
try {
  const runs = [];
  for (let i = 0; i < 3; i++) {
    const { lhr } = await lighthouse("http://localhost:4174/", {
      port: PORT,
      onlyCategories: Object.keys(WANTED),
      logLevel: "error",
    });
    if (lhr.runtimeError) throw new Error(lhr.runtimeError.message);
    runs.push(lhr);
  }
  for (const [name, wanted] of Object.entries(WANTED)) {
    const scores = runs.map((r) => Math.round((r.categories[name].score ?? 0) * 100)).sort((a, b) => a - b);
    const ok = scores[1] >= wanted;
    failed ||= !ok;
    console.log(`${ok ? "ok    " : "FAILED"} ${name}: ${scores[1]} (wanted ${wanted}, runs ${scores.join(", ")})`);
    if (ok) continue;
    for (const { id } of runs[0].categories[name].auditRefs) {
      const audit = runs[0].audits[id];
      if (audit.score !== null && audit.score < 0.9) console.log(`         ${id}: ${audit.displayValue ?? audit.title}`);
    }
  }
} finally {
  await chrome.close();
  await server.close();
}
process.exit(failed ? 1 : 0);
