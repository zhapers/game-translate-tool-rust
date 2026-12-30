// Round-trip: export-view -> GUI-shaped delta+journal -> apply-edits --view.
// Mirrors ui/app.js saveTab file shapes exactly. Usage: node scripts/roundtrip-test.mjs
import { execFileSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { randomUUID } from "node:crypto";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const engine = join(root, "../app/target/release/gtrans");
const work = join(root, "test-roundtrip");
rmSync(work, { recursive: true, force: true });
mkdirSync(join(work, "edits"), { recursive: true });
cpSync(join(root, "../record-fixtures/sample.po"), join(work, "project.po"));
const run = (args) => execFileSync(engine, args, { cwd: work, encoding: "utf8" });

console.log(run(["export-view", "project.po", "-o", "view.json", "--json"]).trim());
const view = JSON.parse(readFileSync(join(work, "view.json"), "utf8"));
console.assert(view.schema === 2 && view.units.length > 0, "view schema/units");
const unit = view.units.find((u) => u.status === "new") || view.units[0];
const edits = [{ uid: unit.uid, target: "Hasil edit GUI" }];
const batchId = randomUUID();
const batchPath = join(work, "edits", batchId + ".json");
writeFileSync(join(work, "edits/gui-pending.json"), JSON.stringify({
  BaseHash: view.po_sha256, Remaining: edits, ActivePath: batchPath,
  LastCommittedPath: null, Completed: 0, Total: edits.length }));
writeFileSync(batchPath, JSON.stringify({
  schema: "gtrans.edits/1", batch_id: batchId,
  created_at: new Date().toISOString().replace(/\.\d+Z$/, "Z"),
  base_po_sha256: view.po_sha256, edits }) + "\n");
const out = run(["apply-edits", "project.po", batchPath, "--view", "view.json", "--json"]).trim();
console.log(out);
const result = JSON.parse(out);
console.assert(result.status === "applied" && result.accepted === 1 && result.batch_id === batchId, "result");
writeFileSync(batchPath + ".done", batchId);
rmSync(join(work, "edits/gui-pending.json"));
const view2 = JSON.parse(readFileSync(join(work, "view.json"), "utf8"));
const edited = view2.units.find((u) => u.uid === unit.uid);
console.assert(edited.target === "Hasil edit GUI", "target applied");
console.assert(view2.po_sha256 === result.po_hash, "hash chain");
console.assert(existsSync(batchPath + ".result.json"), "result file");
console.log(`ROUNDTRIP OK uid=${unit.uid} status=${edited.status} translated=${view2.translated}/${view2.total}`);
