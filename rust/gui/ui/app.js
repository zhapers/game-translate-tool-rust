"use strict";
/* GT Review — Tauri frontend, vanilla JS (ponytail: no framework).
   Contract: GUI writes only delta JSON + gui-pending.json journal, then
   spawns gtrans engine. Never writes PO or view.json itself. */
const T = window.__TAURI__;
const inTauri = !!(T && T.core);
const invoke = inTauri ? T.core.invoke : null;
const $ = (s) => document.querySelector(s);
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({"&":"&amp;","<":"&lt;",">":"&gt;",'"':"&quot;","'":"&#39;"}[c]));
const fmt = (n) => Number(n || 0).toLocaleString("id-ID");
const pct1 = (a, b) => (b ? (100 * a / b).toFixed(1).replace(".", ",") : "0,0") + "%";
const joinPath = (...parts) => {
  const joined = parts.filter(Boolean).join("/");
  const unc = joined.startsWith("//") && !joined.startsWith("///");
  const clean = joined.replace(/\/{2,}/g, "/");
  return unc ? "/" + clean : clean;
};
const dirOf = (p) => { const i = Math.max(p.lastIndexOf("/"), p.lastIndexOf("\\")); return i > 0 ? p.slice(0, i) : p; };
const baseOf = (p) => p.split(/[\\/]/).pop();
const isAbs = (p) => /^([A-Za-z]:[\\/]|\/)/.test(p);
const guid = () => crypto.randomUUID ? crypto.randomUUID() : "xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx".replace(/[xy]/g, (c) => {
  const r = Math.random() * 16 | 0; return (c === "x" ? r : (r & 0x3 | 0x8)).toString(16); });

const LOCALES = [["en","English"],["id","Indonesian"],["es","Spanish"],["pt-BR","Portuguese (Brazil)"],
  ["fr","French"],["de","German"],["it","Italian"],["nl","Dutch"],["ru","Russian"],["pl","Polish"],
  ["tr","Turkish"],["vi","Vietnamese"],["th","Thai"],["zh-Hans","Chinese (Simplified)"],["ja","Japanese"],
  ["ko","Korean"],["ar","Arabic"]];
const STATUS_LABEL = {new:"Pending", translated:"Done", fuzzy:"Fuzzy", "no-translate":"Skipped", "empty-source":"Empty source"};
const FILTERS = [["all","All"],["new","Pending"],["translated","Done"],["fuzzy","Fuzzy"]];

const state = {
  tabs: [], active: -1, theme: localStorage.getItem("gt-theme") || "dark",
  locale: localStorage.getItem("gt-locale") || "id", busy: false,
  shellStatus: {kind:"info", text:"Create a project, resume an existing view.json, or scan a game folder."},
  create: {source:"", workspace:"", unpack:true},
  provider: {base_url:"", model:"", api_key:"", max_rpm: 0}, translate: null,
};
document.documentElement.dataset.theme = state.theme;

/* ---------- bridge ---------- */
async function readText(p){ return invoke("read_text", {path:p}); }
async function writeAtomic(p, c){ return invoke("write_text_atomic", {path:p, content:c}); }
async function exists(p){ return inTauri ? invoke("path_exists", {path:p}) : false; }
async function runEngine(args, cwd, timeoutSecs, apiKey = null){
  if (!inTauri) throw new Error("Engine needs the Tauri app (browser demo mode).");
  return invoke("run_engine", {args, cwd: cwd || null, timeoutSecs, apiKey: apiKey || null});
}
async function pickFile(filters){
  if (!inTauri) return null;
  return T.dialog.open({multiple:false, filters});
}
async function pickFiles(){
  if (!inTauri) return null;
  return T.dialog.open({multiple:true});
}
async function pickDir(){
  if (!inTauri) return null;
  return T.dialog.open({directory:true, multiple:false});
}

/* ---------- status ---------- */
function setStatus(kind, text){
  const tab = state.tabs[state.active];
  if (tab) tab.status = {kind, text}; else state.shellStatus = {kind, text};
  renderStatus();
}
function renderStatus(){
  const tab = state.tabs[state.active];
  const s = tab ? tab.status : state.shellStatus;
  const badge = $("#status-badge");
  badge.textContent = {info:"Info", working:"Working", success:"Success", failed:"Failed"}[s.kind] || "Info";
  badge.className = "badge " + s.kind;
  $("#status-text").textContent = s.text;
  $("#statusbar").className = s.kind === "success" ? "ok" : s.kind === "failed" ? "fail" : "";
  const dirty = tab ? dirtyRows(tab).length : 0;
  const dc = $("#dirty-count");
  dc.textContent = dirty ? `${dirty} unsaved edit(s)` : "";
  dc.classList.toggle("hidden", !dirty);
}

/* ---------- tab model ---------- */
function dirtyRows(tab){ return tab.rows.filter((r) => r.dirty); }
function tabTitle(tab){ return `${baseOf(dirOf(tab.viewPath))}/${baseOf(tab.viewPath)}`; }
function parseView(text, viewPath){
  const doc = JSON.parse(text);
  if (!doc || typeof doc !== "object" || doc.schema !== 2) throw new Error("view.json schema must be 2.");
  const rows = (doc.units || []).map((u, i) => ({
    idx: i + 1, uid: u.uid ?? "", source: u.source ?? "", target: u.target ?? "",
    status: (u.status || "new").trim() || "new", flags: u.flags || [], dirty: false, fuzzyPending: false,
    aiDraft: null, aiViolations: [], aiApproved: false,
  }));
  // Old view.json on Windows may carry "/D:/...", verbatim "//?/D:/...",
  // or "///"+"?/D:/..." (pre-fix engine + canonicalize verbatim workspace,
  // os error 161 on save). Normalize any leading verbatim/drive-slash
  // form to plain "D:/..." / "//server/share/..." so it opens+saves.
  const rawPo = doc.po ? doc.po
    .replace(/^[\\/]+\?[\\/]+UNC[\\/]+/i, "//")
    .replace(/^[\\/]+\?[\\/]+/, "")
    .replace(/^\/+([A-Za-z]:[\\/])/, "$1") : null;
  const po = rawPo ? (isAbs(rawPo) ? rawPo : joinPath(dirOf(viewPath), rawPo)) : null;
  return {viewPath, doc, rows, po, locale: doc.locale || "id",
    hash: /^[0-9a-fA-F]{64}$/.test(doc.po_sha256 || "") ? doc.po_sha256.toLowerCase() : null,
    filter: "all", search: "", category: "All", selectedUid: rows[0]?.uid || null,
    layout: "focus", drawer: false, detail: true, pending: null, pendingInvalid: false,
    status: {kind:"info", text:""}, filtered: rows};
}
function counts(tab){
  const d = tab.doc;
  return {total: d.total ?? tab.rows.length, translated: d.translated ?? 0,
          fuzzy: d.fuzzy ?? 0, pending: d.pending ?? 0};
}
function categoryOf(uid){
  const s = uid.toLowerCase();
  const rules = [["Description",/desc|description|tooltip/],["Dialog",/dialog|dlg|talk|conversation/],
    ["Tutorial & help",/tutorial|help|hint|guide/],["Quest",/quest|mission|objective/],
    ["Item",/item|weapon|armor|potion/],["Character",/char|npc|name/],
    ["Location",/loc|place|map|region/],["Stats & perks",/stat|perk|skill|ability/],
    ["Menu & UI",/menu|ui|button|label/],["System",/system|error|save|load/]];
  for (const [name, re] of rules) if (re.test(s)) return name;
  return "Other";
}
function categories(tab){
  const map = new Map();
  for (const r of tab.rows){
    const c = categoryOf(r.uid);
    if (!map.has(c)) map.set(c, {name:c, total:0, done:0});
    const e = map.get(c); e.total++;
    if (r.status === "translated" || r.status === "fuzzy") e.done++;
  }
  const order = ["Description","Dialog","Tutorial & help","Quest","Item","Character","Location","Stats & perks","Menu & UI","System","Other"];
  return [{name:"All", total:tab.rows.length, done:tab.rows.filter(r=>r.status==="translated"||r.status==="fuzzy").length},
          ...order.filter((n)=>map.has(n)).map((n)=>map.get(n))];
}
function applyFilter(tab){
  const q = tab.search.trim().toLowerCase();
  tab.filtered = tab.rows.filter((r) =>
    (tab.filter === "all" || r.status === tab.filter) &&
    (tab.category === "All" || categoryOf(r.uid) === tab.category) &&
    (!q || r.source.toLowerCase().includes(q) || r.target.toLowerCase().includes(q) || r.uid.toLowerCase().includes(q)));
  if (!tab.filtered.some((r) => r.uid === tab.selectedUid)) tab.selectedUid = tab.filtered[0]?.uid || null;
}
function selectedRow(tab){ return tab.rows.find((r) => r.uid === tab.selectedUid) || null; }
function editLocked(tab, row){
  return !tab.hash || !tab.po || state.busy || tab.pendingInvalid || !!tab.pending ||
         (row && row.status === "no-translate");
}

/* ---------- open / journal restore ---------- */
async function openView(viewPath, focus = true){
  const existing = state.tabs.findIndex((t) => t.viewPath === viewPath);
  if (existing >= 0){ state.active = existing; render(); return state.tabs[existing]; }
  const tab = parseView(await readText(viewPath), viewPath);
  const dup = state.tabs.findIndex((t) => (tab.po && t.po === tab.po));
  if (dup >= 0){ state.active = dup; render(); return state.tabs[dup]; }
  await restorePending(tab);
  await loadAiDrafts(tab);
  applyFilter(tab);
  tab.status = tab.pendingInvalid
    ? {kind:"failed", text:"Pending edits need manual review before editing. Use Reload latest PO to back them up."}
    : tab.pending
    ? {kind:"info", text:`${tab.pending.remaining.length} pending edit(s) restored. Retry save, or reload latest PO.`}
    : !tab.hash
    ? {kind:"info", text:"Read-only: this view has no po_sha256 snapshot hash."}
    : {kind:"success", text:`Ready to edit. Rows: ${fmt(tab.rows.length)}.`};
  state.tabs.push(tab);
  if (focus) state.active = state.tabs.length - 1;
  render();
  return tab;
}
async function restorePending(tab){
  if (!tab.po || !inTauri) return;
  const editsDir = joinPath(dirOf(tab.po), "edits");
  const journalPath = joinPath(editsDir, "gui-pending.json");
  try{
    if (await exists(journalPath)){
      const j = JSON.parse(await readText(journalPath));
      const remaining = (j.Remaining || []).map((e) => ({uid:e.uid, target:e.target, ...(e.fuzzy ? {fuzzy:true} : {})}));
      const uids = new Set(remaining.map((e) => e.uid));
      if (!remaining.length || uids.size !== remaining.length || (j.Completed + remaining.length !== j.Total && j.Total)){
        tab.pendingInvalid = true; return;
      }
      tab.pending = {baseHash:(j.BaseHash || "").toLowerCase(), remaining,
                     activePath:j.ActivePath || null, completed:j.Completed || 0, total:j.Total || remaining.length};
    } else if (await exists(editsDir)){
      const names = (await invoke("list_dir", {path:editsDir}))
        .filter((n) => n.endsWith(".json") && !n.endsWith(".result.json"));
      if (names.length === 1){
        const batch = JSON.parse(await readText(joinPath(editsDir, names[0])));
        if (batch.schema === "gtrans.edits/1" && Array.isArray(batch.edits)){
          tab.pending = {baseHash:(batch.base_po_sha256 || "").toLowerCase(),
            remaining: batch.edits.map((e) => ({uid:e.uid, target:e.target, ...(e.fuzzy ? {fuzzy:true} : {})})),
            activePath: joinPath(editsDir, names[0]), completed:0, total:batch.edits.length};
        }
      } else if (names.length > 1){ tab.pendingInvalid = true; return; }
    }
  }catch(e){ tab.pendingInvalid = true; return; }
  if (tab.pending){
    const byUid = new Map(tab.rows.map((r) => [r.uid, r]));
    for (const e of tab.pending.remaining){
      const row = byUid.get(e.uid);
      if (row){ row.target = e.target; row.dirty = true; row.fuzzyPending = !!e.fuzzy; }
    }
  }
}

/* ---------- save: journal + chunked delta + apply-edits ---------- */
async function saveTab(tab, advance){
  const edits = tab.pending ? tab.pending.remaining
    : dirtyRows(tab).map((r) => ({uid:r.uid, target:r.target, ...(r.fuzzyPending ? {fuzzy:true} : {})}));
  if (!edits.length){ setStatus("info", "Nothing to save."); return; }
  if (!tab.po || !tab.hash){ setStatus("failed", "Read-only view: no PO snapshot hash."); return; }
  state.busy = true; render();
  const editsDir = joinPath(dirOf(tab.po), "edits");
  const journalPath = joinPath(editsDir, "gui-pending.json");
  let remaining = edits.slice();
  let baseHash = tab.pending?.baseHash || tab.hash;
  const total = tab.pending?.total || edits.length;
  let completed = tab.pending?.completed || 0;
  try{
    while (remaining.length){
      const chunk = remaining.slice(0, 50);
      const batchId = guid();
      const batchPath = joinPath(editsDir, batchId + ".json");
      await writeAtomic(journalPath, JSON.stringify({
        BaseHash: baseHash, Remaining: remaining, ActivePath: batchPath,
        LastCommittedPath: null, Completed: completed, Total: total}));
      const delta = {schema:"gtrans.edits/1", batch_id:batchId,
        created_at:new Date().toISOString().replace(/\.\d+Z$/, "Z"),
        base_po_sha256:baseHash, edits:chunk};
      await writeAtomic(batchPath, JSON.stringify(delta) + "\n");
      setStatus("working", `Saving edits... ${completed + chunk.length} of ${total}.`);
      const res = await runEngine(["apply-edits", tab.po, batchPath, "--view", tab.viewPath, "--json"],
                                  dirOf(tab.po), 900);
      let result = null;
      try{ result = JSON.parse(res.stdout); }catch(_){}
      if (!result || !["applied","already_applied","recovered"].includes(result.status)){
        tab.pending = {baseHash, remaining, activePath:batchPath, completed, total};
        const msg = result?.status === "stale_base"
          ? "PO changed since this view was made. Reload latest PO; do not edit the batch hash by hand."
          : result?.status === "rejected"
          ? "Rejected: " + (result.errors || []).map((e) => `${e.uid}: ${e.message}`).join("; ")
          : (res.stderr || res.stdout || "apply-edits failed");
        setStatus("failed", msg);
        return;
      }
      if (result.batch_id !== batchId || result.accepted !== chunk.length ||
          !/^[0-9a-fA-F]{64}$/.test(result.po_hash || "")){
        tab.pending = {baseHash, remaining, activePath:batchPath, completed, total};
        setStatus("failed", "Engine result did not verify (batch/accepted/hash). Journal kept.");
        return;
      }
      await writeAtomic(batchPath + ".done", batchId);
      completed += chunk.length;
      remaining = remaining.slice(chunk.length);
      baseHash = result.po_hash.toLowerCase();
    }
    await invoke("remove_file", {path:journalPath}).catch(() => {});
    tab.pending = null;
    const fresh = parseView(await readText(tab.viewPath), tab.viewPath);
    const keepUid = tab.selectedUid;
    Object.assign(tab, fresh, {filter:tab.filter, search:tab.search, category:tab.category,
      layout:tab.layout, drawer:tab.drawer, selectedUid:keepUid});
    await loadAiDrafts(tab);
    applyFilter(tab);
    if (advance){
      const i = tab.filtered.findIndex((r) => r.uid === tab.selectedUid);
      if (i >= 0 && i + 1 < tab.filtered.length) tab.selectedUid = tab.filtered[i + 1].uid;
    }
    setStatus("success", `${total} edit(s) saved to project.`);
  }catch(e){
    tab.pending = {baseHash, remaining, activePath:null, completed, total};
    setStatus("failed", String(e.message || e));
  }finally{ state.busy = false; render(); }
}

async function reloadLatestPo(tab){
  if (!tab.po) return;
  state.busy = true; render();
  try{
    const tmpView = joinPath(dirOf(tab.viewPath), `reload-${guid()}.json`);
    const res = await runEngine(["export-view", tab.po, "-o", tmpView, "--json"], dirOf(tab.po), 300);
    if (res.code !== 0) throw new Error(res.stderr || res.stdout || "export-view failed");
    const fresh = parseView(await readText(tmpView), tab.viewPath);
    if (fresh.po !== tab.po) throw new Error("Reloaded view points at a different PO.");
    const editsDir = joinPath(dirOf(tab.po), "edits");
    let backup = null;
    if (await exists(editsDir)){
      backup = joinPath(dirOf(tab.po), `edits-backup-${guid()}`);
      await invoke("move_path", {from:editsDir, to:backup});
    }
    await invoke("move_path", {from:tmpView, to:tab.viewPath});
    Object.assign(tab, fresh, {filter:"all", search:"", category:"All", pending:null, pendingInvalid:false});
    tab.backupPath = backup;
    await loadAiDrafts(tab);
    applyFilter(tab);
    setStatus("success", backup ? `Reloaded latest PO. Old edits backed up to ${backup}.` : "Reloaded latest PO.");
  }catch(e){ setStatus("failed", String(e.message || e)); }
  finally{ state.busy = false; render(); }
}

/* ---------- create / scan / export / archives ---------- */
function validLocale(code){
  return /^[A-Za-z]{2,3}(-[A-Za-z0-9]{1,8})*$/.test(code) && code.length >= 2 && code.length <= 63;
}
async function createProject(reportPath){
  const {source, workspace, unpack} = state.create;
  if (!validLocale(state.locale)){ setStatus("failed", `Invalid locale code: ${state.locale}`); return; }
  if (!source || !workspace){ setStatus("failed", "Pick source and an empty workspace folder first."); return; }
  const norm = (p) => p.replace(/\\/g, "/").toLowerCase().replace(/\/+$/, "");
  const overlaps = (a, b) => norm(a) === norm(b) || norm(a).startsWith(norm(b) + "/") ||
                             norm(b).startsWith(norm(a) + "/");
  for (const s of source.split(";").map((x) => x.trim()).filter(Boolean)){
    if (overlaps(s, workspace)){
      setStatus("failed", "Workspace must be a separate empty folder, not the source folder or inside it. Pick another workspace folder.");
      return;
    }
  }
  state.busy = true; showOverlay(overlayBusy("Preparing project", "Source files stay unchanged. Importing copies text into the workspace."));
  try{
    const sources = source.split(";").map((s) => s.trim()).filter(Boolean);
    const args = [...sources, "--project", workspace, "--locale", state.locale,
                  unpack ? "--unpack" : "--no-unpack", "--json"];
    if (reportPath) args.push("--report", reportPath);
    const res = await runEngine(["import-folder", ...args], null, 900);
    const report = JSON.parse(await readText(joinPath(workspace, "import.json")));
    const projects = report.projects || [];
    const clean = report.state === "ready" && projects.length && !(report.errors || []).length &&
                  !(report.limits_reached || []).length && !(report.skipped || []).length &&
                  !report.archive_export_requires_repack;
    if (clean){
      hideOverlay();
      for (const p of projects) await openView(p.view_path, false);
      state.active = state.tabs.length - projects.length;
      setStatus("success", `Project ready. ${projects.length} project(s) opened.`);
    } else {
      showImportReport(report, res);
    }
  }catch(e){ hideOverlay(); setStatus("failed", String(e.message || e)); }
  finally{ state.busy = false; render(); }
}
function showImportReport(report, res){
  const lines = [`state: ${report.state}`, `projects: ${(report.projects || []).length}`,
    ...((report.projects || []).map((p) => `  ${p.adapter_id}: ${fmt(p.units)} units, ${fmt(p.files)} files`)),
    ...((report.skipped || []).map((s) => `skipped: ${s.path} — ${s.reason}`)),
    ...((report.errors || []).map((s) => `error: ${s.path} — ${s.reason}`)),
    ...(report.archive_export_requires_repack ? ["Archive export will require repacking."] : []),
    res && res.stderr ? res.stderr : ""].filter(Boolean).join("\n");
  const canOpen = report.state === "ready" && (report.projects || []).length &&
                  !(report.errors || []).length && !(report.limits_reached || []).length;
  showOverlay(`<div class="card"><h2>Project operation result</h2><pre>${esc(lines)}</pre>
    <div class="actions"><button id="ov-open" class="primary" ${canOpen ? "" : "disabled"}>Open imported text</button>
    <button id="ov-cancel">Cancel</button></div></div>`);
  $("#ov-cancel").onclick = hideOverlay;
  const open = $("#ov-open");
  if (open) open.onclick = async () => {
    hideOverlay();
    for (const p of report.projects) await openView(p.view_path, false);
    state.active = state.tabs.length - report.projects.length;
    render();
  };
}
async function scanGame(){
  const folder = await pickDir();
  if (!folder) return;
  state.busy = true; showOverlay(overlayBusy("Scanning game folder", "Looking for translatable text. Nothing is copied yet."));
  try{
    const work = joinPath(state.root, "work", "scan-" + guid().slice(0, 8));
    await invoke("make_dir", {path:work});
    const reportPath = joinPath(work, "scan-report.json");
    const res = await runEngine(["scan", folder, "--out", reportPath], work, 420);
    const report = JSON.parse(await readText(reportPath));
    if (report.schema_version !== 1) throw new Error("scan report schema must be 1.");
    showScanConfirm(folder, work, report, res);
  }catch(e){ hideOverlay(); setStatus("failed", String(e.message || e)); }
  finally{ state.busy = false; render(); }
}
function showScanConfirm(folder, work, report, res){
  const cands = (report.candidates || []).map((c) => ({...c,
    include: !!c.adapter_id && (c.role === "primary" || c.role === "supplemental")}));
  const incomplete = report.inventory_complete === false;
  const renderList = () => cands.map((c, i) => `<div class="scan-row">
      <button data-i="${i}" ${c.adapter_id ? "" : "disabled"}>${c.include ? "Skip" : "Include"}</button>
      <span class="p" title="${esc(c.rel_path)}">${esc(c.rel_path)}</span>
      <span class="muted">${esc(c.adapter_id || "no reader")} · ${c.n_entries == null ? "?" : fmt(c.n_entries)}</span>
    </div>`).join("") || `<div class="scan-row">No candidates.</div>`;
  showOverlay(`<div class="card"><h2>${incomplete ? "Scan stopped before it finished" :
      cands.some((c) => c.include) ? "Ready to start translating" : "No translation text selected"}</h2>
    <p class="muted">${fmt(cands.filter((c) => c.include).length)} of ${fmt(cands.length)} files selected ·
    ${fmt(report.files_visited)} visited · ${fmt(report.containers_opened)} containers</p>
    <div class="scan-list" id="scan-list">${renderList()}</div>
    <div class="actions">
      ${incomplete ? "" : `<button id="ov-start" class="primary">Start</button>`}
      <button id="ov-cancel">Cancel</button></div></div>`);
  $("#scan-list").onclick = (e) => {
    const b = e.target.closest("button[data-i]"); if (!b) return;
    const c = cands[Number(b.dataset.i)]; c.include = !c.include;
    $("#scan-list").innerHTML = renderList();
  };
  $("#ov-cancel").onclick = hideOverlay;
  const start = $("#ov-start");
  if (start) start.onclick = async () => {
    const confirmed = {...report, candidates: cands.map(({include, ...c}) => ({...c, include}))};
    const confirmedPath = joinPath(work, "confirmed-scan.json");
    await writeAtomic(confirmedPath, JSON.stringify(confirmed, null, 2));
    const workspace = await pickDir();
    if (!workspace){ hideOverlay(); return; }
    state.create = {source: folder, workspace, unpack: true};
    hideOverlay();
    await createProject(confirmedPath);
  };
}
async function exportGameFiles(tab){
  if (!tab.po || dirtyRows(tab).length || tab.pending){ setStatus("failed", "Save all edits before exporting."); return; }
  const out = await pickDir();
  if (!out) return;
  state.busy = true; render();
  try{
    let meta = {};
    const metaPath = tab.po.replace(/\.po$/i, ".meta.json");
    if (await exists(metaPath)) meta = JSON.parse(await readText(metaPath));
    const norm = (p) => p.replace(/\\/g, "/").toLowerCase().replace(/\/$/, "");
    const inside = (a, b) => norm(a) === norm(b) || norm(a).startsWith(norm(b) + "/");
    for (const protectedPath of [meta.source_root, meta.original_source_root,
                                 ...(meta.protected_source_files || []).map(dirOf)].filter(Boolean)){
      if (inside(out, protectedPath) || inside(protectedPath, out))
        throw new Error(`Export folder overlaps protected source: ${protectedPath}`);
    }
    const res = await runEngine(["apply", tab.po, "-o", out, "--json"], dirOf(tab.po), 900);
    if (res.code !== 0) throw new Error(res.stderr || res.stdout || "apply failed");
    let n = "";
    try{ n = `${fmt(JSON.parse(res.stdout).files_written)} file(s). `; }catch(_){}
    setStatus("success", `Exported to ${out}. ${n}Back up game files before copying these in.`);
  }catch(e){ setStatus("failed", String(e.message || e)); }
  finally{ state.busy = false; render(); }
}
async function buildArchives(tab){
  const metaPath = tab.po.replace(/\.po$/i, ".meta.json");
  const meta = JSON.parse(await readText(metaPath));
  const workspace = meta.import_workspace;
  if (!workspace) throw new Error("No import workspace in project meta.");
  const out = await pickDir();
  if (!out) return;
  state.busy = true; showOverlay(overlayBusy("Building archives", "Repacking translated archives. This can take a while."));
  try{
    const res = await runEngine(["build-archives", workspace, "--out", out], null, 900);
    let report = {};
    try{ report = JSON.parse(res.stdout); }catch(_){}
    const lines = [`state: ${report.state || res.code}`,
      ...((report.archives || []).map((a) => `${a.path} (${a.format}, ${fmt(a.members)} members)`)),
      ...((report.warnings || []).map((w) => `warning: ${w}`)),
      ...((report.errors || []).map((w) => `error: ${w}`)),
      "ZIP/Unreal full rebuilds only. No Oodle, encrypted, signed, IoStore, or BA2 support."].join("\n");
    showOverlay(`<div class="card"><h2>Archive result</h2><pre>${esc(lines)}</pre>
      <div class="actions"><button id="ov-cancel" class="primary">Close</button></div></div>`);
    $("#ov-cancel").onclick = hideOverlay;
  }catch(e){ hideOverlay(); setStatus("failed", String(e.message || e)); }
  finally{ state.busy = false; render(); }
}

/* ---------- overlay ---------- */
function showOverlay(html){ const o = $("#overlay"); o.innerHTML = html; o.classList.remove("hidden"); }
function hideOverlay(){ const o = $("#overlay"); o.classList.add("hidden"); o.innerHTML = ""; }
function overlayBusy(title, copy){
  return `<div class="card"><h2>${esc(title)}</h2><div class="spin"><i></i></div><p class="muted">${esc(copy)}</p></div>`;
}
function confirmOverlay(title, copy, confirmLabel){
  return new Promise((resolve) => {
    showOverlay(`<div class="card" style="width:min(420px,100%)"><h2>${esc(title)}</h2><p>${esc(copy)}</p>
      <div class="actions"><button id="ov-no" class="primary">Cancel</button>
      <button id="ov-yes">${esc(confirmLabel)}</button></div></div>`);
    $("#ov-no").onclick = () => { hideOverlay(); resolve(false); };
    $("#ov-yes").onclick = () => { hideOverlay(); resolve(true); };
    $("#ov-no").focus();
  });
}

/* ---------- render ---------- */
function render(){
  const tab = state.tabs[state.active];
  $("#locale-bar").classList.toggle("hidden", state.tabs.length > 0);
  $("#toolbar").classList.toggle("hidden", !tab);
  $("#tabstrip").classList.toggle("hidden", !state.tabs.length);
  $("#tab-title").textContent = tab ? `${tabTitle(tab)} · ${tab.locale}` : "";
  const c = tab ? counts(tab) : {total:0, translated:0, fuzzy:0, pending:0};
  $("#progress-fill").style.width = c.total ? (100 * (c.translated + c.fuzzy) / c.total) + "%" : "0";
  if (tab){
    const chipCounts = {all:c.total, new:c.pending, translated:c.translated, fuzzy:c.fuzzy};
    $("#chips").innerHTML = FILTERS.map(([key, label]) =>
      `<button data-filter="${key}" class="${tab.filter === key ? "on" : ""}">${label}<span class="n">${fmt(chipCounts[key])}</span></button>`).join("");
    const dirty = dirtyRows(tab).length;
    const save = $("#btn-save");
    save.textContent = dirty ? `Save (${dirty})` : "Save";
    save.disabled = state.busy || (!dirty && !tab.pending) || !tab.hash;
    $("#btn-retry").classList.toggle("hidden", !tab.pending);
    $("#btn-retry").disabled = state.busy;
    $("#btn-export").disabled = state.busy || !!dirty || !!tab.pending || !tab.po;
    const trBtn = $("#btn-translate");
    trBtn.classList.remove("hidden");
    trBtn.disabled = state.busy || !tab.po || !tab.hash;
    if (document.activeElement !== $("#search")) $("#search").value = tab.search;
    const cats = categories(tab);
    const sel = $("#section-select");
    sel.classList.toggle("hidden", cats.length <= 2);
    sel.innerHTML = cats.map((x) => `<option ${x.name === tab.category ? "selected" : ""}>${esc(x.name)}</option>`).join("");
  } else {
    $("#section-select").classList.add("hidden");
    $("#btn-translate").classList.add("hidden");
    $("#btn-translate").disabled = true;
  }
  $("#tabstrip").innerHTML = state.tabs.map((t, i) =>
    `<div class="tab ${i === state.active ? "on" : ""}" data-tab="${i}" title="${esc(t.viewPath)}">
       ${dirtyRows(t).length ? '<span class="dot">•</span>' : ""}<span class="ellipsis">${esc(tabTitle(t))}</span>
       <span class="muted">${esc(t.locale)}</span><button class="x" data-close="${i}" aria-label="Close tab">×</button></div>`).join("");
  $("#main").innerHTML = tab ? workbenchHtml(tab) : emptyHtml();
  if (tab) bindWorkbench(tab); else bindEmpty();
  renderStatus();
}
function emptyHtml(){
  const c = state.create;
  return `<div class="empty"><div class="empty-inner">
    <h1>Create a translation project</h1>
    <p class="muted">Pick game text, choose an empty workspace, then review and edit translations here.
    Source files stay unchanged.</p>
    <div class="field"><label for="src">Source folder or files</label>
      <div class="row"><input id="src" value="${esc(c.source)}" placeholder="Game folder, or files separated by ;">
      <button id="src-folder">Folder...</button><button id="src-files">Files...</button></div></div>
    <div class="field"><label for="ws">Empty workspace</label>
      <div class="row"><input id="ws" value="${esc(c.workspace)}" placeholder="New empty folder for the project">
      <button id="ws-browse">Browse...</button></div></div>
    <label class="check"><input type="checkbox" id="unpack" ${c.unpack ? "checked" : ""}>
      Unpack supported archives</label>
    <div class="actions">
      <button id="btn-create" class="primary" ${state.busy ? "disabled" : ""}>Create project</button>
      <button id="btn-resume">Resume existing</button>
      <button id="btn-scan">Find files in game...</button>
    </div></div></div>`;
}
function bindEmpty(){
  const sync = () => { state.create.source = $("#src").value; state.create.workspace = $("#ws").value;
                       state.create.unpack = $("#unpack").checked; };
  $("#src-folder").onclick = async () => { const p = await pickDir(); if (p){ $("#src").value = p; sync(); } };
  $("#src-files").onclick = async () => { const p = await pickFiles();
    if (p && p.length){ $("#src").value = p.join("; "); sync(); } };
  $("#ws-browse").onclick = async () => { const p = await pickDir(); if (p){ $("#ws").value = p; sync(); } };
  $("#btn-create").onclick = () => { sync(); createProject(); };
  $("#btn-resume").onclick = resumeExisting;
  $("#btn-scan").onclick = scanGame;
}
async function resumeExisting(){
  const p = await pickFile([{name:"view.json", extensions:["json"]}]);
  if (!p) return;
  try{ await openView(p); }catch(e){ setStatus("failed", String(e.message || e)); }
}
function agentPrompt(tab){
  return `Use the gtrans CLI for PO "${tab.po || ""}". Translate English source text into locale ${tab.locale}. ` +
    `Run: gtrans export-view "${tab.po || ""}" -o view.json --json, read pending units, write edit deltas ` +
    `(schema gtrans.edits/1, max 50 edits per batch, base_po_sha256 from view.json), then ` +
    `gtrans apply-edits "${tab.po || ""}" <delta.json> --view view.json --json and gtrans validate "${tab.po || ""}" --json. ` +
    `Preserve placeholders and no-translate units. Report validation results. Do not run apply or modify source game files.`;
}
function workbenchHtml(tab){
  const c = counts(tab);
  const row = selectedRow(tab);
  const cats = categories(tab);
  const showCats = tab.layout === "dock" && cats.length > 2;
  const draftCount = tab.rows.filter((r) => r.aiDraft != null).length;
  const visibleDrafts = tab.filtered.filter((r) => r.aiDraft != null).length;
  return `
  <div class="wb-head">
    <select id="layout" aria-label="Layout">
      ${[["focus","Focus Stream"],["split","Split-Deck"],["dock","Dock"]].map(([v,l]) =>
        `<option value="${v}" ${tab.layout === v ? "selected" : ""}>${l}</option>`).join("")}
    </select>
    <span>Project target: <strong>${esc(tab.locale)}</strong></span>
    <span class="prog">${fmt(c.translated + c.fuzzy)} of ${fmt(c.total)} · ${pct1(c.translated + c.fuzzy, c.total)}</span>
    ${draftCount ? `<span class="muted">${draftCount} draft AI</span>` : ""}
    ${visibleDrafts ? `<button id="btn-approve-all" title="Setujui semua draft AI di tampilan ini">Setujui semua (${visibleDrafts})</button>` : ""}
    <span class="spacer"></span>
    <button id="btn-drawer" class="ghost">${tab.drawer ? "Hide project" : "Project / agent"}</button>
  </div>
  ${tab.pending || tab.pendingInvalid ? `<div class="banner">
      <span>${tab.pendingInvalid ? "Pending edits are inconsistent and need review." :
        `${tab.pending.remaining.length} pending edit(s) not yet applied to the PO.`}</span>
      <span class="spacer"></span>
      ${tab.pending ? `<button id="btn-retry2" class="primary">Retry save</button>` : ""}
      <button id="btn-reload">Reload latest PO...</button></div>` : ""}
  ${tab.drawer ? `<div class="drawer">
      <div class="path">Work folder: ${esc(dirOf(tab.viewPath))}</div>
      <div class="path">PO: ${esc(tab.po || "(none)")}</div>
      ${tab.backupPath ? `<div class="path">Recovery backup: ${esc(tab.backupPath)}</div>` : ""}
      <label class="muted" for="agent-prompt">External agent prompt (CLI)</label>
      <textarea id="agent-prompt" readonly>${esc(agentPrompt(tab))}</textarea>
      <div class="actions">
        <button id="btn-open-folder">Open in Explorer</button>
        <button id="btn-archives">Build archives...</button>
      </div></div>` : ""}
  <div class="workbench ${tab.layout === "split" ? "split" : ""}">
    ${showCats ? `<div class="cat-drawer">${cats.map((x) =>
      `<button class="cat ${x.name === tab.category ? "on" : ""}" data-cat="${esc(x.name)}">
        ${esc(x.name)} <span class="muted num">${fmt(x.done)}/${fmt(x.total)}</span>
        <span class="bar"><i style="width:${x.total ? 100 * x.done / x.total : 0}%"></i></span></button>`).join("")}</div>` : ""}
    <div class="queue-wrap"><div class="queue" id="queue" tabindex="0" aria-label="Translation units">
      <div class="queue-inner" id="queue-inner"></div></div></div>
    <div class="editor" id="editor">${editorHtml(tab, row)}</div>
  </div>`;
}
function tokensOf(source){
  return [...new Set(source.match(/\{[^}]*\}|%\d*\$?[sdif]|<[^>]+>/g) || [])];
}
function editorHtml(tab, row){
  if (!row) return `<div class="no-data"><strong>No data in this tab</strong>
    <span>${esc(tab.status.text)}</span></div>`;
  const locked = editLocked(tab, row);
  const tokens = tokensOf(row.source);
  const preview = row.target.replace(/<[^>]+>/g, "");
  const hasDraft = row.aiDraft != null;
  const draftViolations = (row.aiViolations || []).map((v) =>
    `<div class="ai-warn">${esc(v.code || "violation")}: ${esc(v.detail || "")}</div>`).join("");
  return `
    <div style="display:flex;gap:10px;align-items:baseline">
      <strong>Translation studio</strong><span class="uid">${esc(row.uid)}</span>
      <span class="st ${STATUS_LABEL[row.status] ? row.status : "other"}">${esc(STATUS_LABEL[row.status] || row.status)}</span>
      ${row.dirty ? '<span class="unsaved">Unsaved</span>' : ""}
    </div>
    <label>Source</label>
    <div class="srcbox">${esc(row.source) || '<span class="muted">(empty)</span>'}</div>
    ${hasDraft ? `<div class="ai-review">
      <label>Draft AI (belum disimpan)</label>
      <textarea id="ai-draft" placeholder="Draft AI">${esc(row.aiDraft)}</textarea>
      ${draftViolations}
      <div class="actions">
        <label class="check"><input type="checkbox" id="ai-approve" ${row.aiApproved ? "checked" : ""}> Setujui kalimat ini</label>
        <span class="spacer"></span>
        <button id="ai-reject">Tolak draft</button>
      </div>
    </div>` : ""}
    <label for="target">Translation ${locked ? "(locked)" : "(draft until saved)"}</label>
    <textarea id="target" ${locked ? "disabled" : ""} placeholder="Not translated">${esc(row.target)}</textarea>
    ${tokens.length ? `<div class="tokens">${tokens.map((t, i) =>
      `<button data-token="${esc(t)}" ${locked ? "disabled" : ""} title="Insert token${i < 4 ? ` (Alt+${i + 1})` : ""}">${esc(t)}</button>`).join("")}</div>` : ""}
    <div class="preview-wrap"><label>Preview (approximation)</label>
      <div class="preview" id="preview">${esc(preview) || '<span class="muted">—</span>'}</div></div>
    <div class="actions">
      <button id="btn-copy-src" ${locked ? "disabled" : ""}>Copy source to target</button>
      <span class="spacer"></span>
      <button id="btn-save-next" class="primary" ${locked || state.busy ? "disabled" : ""}>Save and next</button>
    </div>`;
}
const ROW_H = 66;
function aiWarnTitle(violations){
  return (violations || []).map((v) => `${v.code || "violation"}: ${v.detail || ""}`).join("; ");
}
function renderQueue(tab){
  const q = $("#queue"), inner = $("#queue-inner");
  if (!q || !inner) return;
  const rows = tab.filtered;
  inner.style.height = rows.length * ROW_H + "px";
  const start = Math.max(0, Math.floor(q.scrollTop / ROW_H) - 4);
  const end = Math.min(rows.length, start + Math.ceil(q.clientHeight / ROW_H) + 8);
  inner.innerHTML = rows.slice(start, end).map((r, i) => {
    const hasDraft = r.aiDraft != null;
    const viol = r.aiViolations || [];
    return `
    <div class="row-card ${r.uid === tab.selectedUid ? "sel" : ""}" data-uid="${esc(r.uid)}"
         style="top:${(start + i) * ROW_H}px;height:${ROW_H}px">
      <div class="meta"><span class="uid">${r.idx}. ${esc(r.uid)}</span>
        ${r.dirty ? '<span class="unsaved">Unsaved</span>' : ""}
        <span class="st ${STATUS_LABEL[r.status] ? r.status : "other"}">${esc(STATUS_LABEL[r.status] || r.status)}</span>
        ${hasDraft ? `<span class="ai-tag">DRAFT AI</span>` : ""}
        ${hasDraft && viol.length ? `<span class="ai-warn" title="${esc(aiWarnTitle(viol))}">token?</span>` : ""}
        ${hasDraft ? `<input type="checkbox" class="ai-check" data-uid="${esc(r.uid)}" ${r.aiApproved ? "checked" : ""} aria-label="Setujui draft AI" title="Setujui draft AI">` : ""}</div>
      <div class="src">${esc(r.source)}</div>
      <div class="tgt">${hasDraft ? esc(r.aiDraft) : (esc(r.target) || "—")}</div>
    </div>`;
  }).join("");
}
function bindWorkbench(tab){
  const q = $("#queue");
  renderQueue(tab);
  const selIdx = tab.filtered.findIndex((r) => r.uid === tab.selectedUid);
  if (selIdx > 0) q.scrollTop = Math.max(0, selIdx * ROW_H - q.clientHeight / 2);
  renderQueue(tab);
  q.onscroll = () => renderQueue(tab);
  q.onclick = (e) => {
    if (e.target.closest(".ai-check")) return;
    const card = e.target.closest(".row-card"); if (!card) return;
    tab.selectedUid = card.dataset.uid; render();
  };
  q.onchange = (e) => {
    const cb = e.target.closest(".ai-check"); if (!cb) return;
    e.stopPropagation();
    if (cb.checked) approveAiRow(tab, cb.dataset.uid);
    else renderQueue(tab);
  };
  q.onkeydown = (e) => {
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    e.preventDefault();
    const i = tab.filtered.findIndex((r) => r.uid === tab.selectedUid);
    const next = tab.filtered[i + (e.key === "ArrowDown" ? 1 : -1)];
    if (next){ tab.selectedUid = next.uid; render(); $("#queue").focus(); }
  };
  $("#layout").onchange = (e) => { tab.layout = e.target.value; render(); };
  $("#btn-drawer").onclick = () => { tab.drawer = !tab.drawer; render(); };
  document.querySelectorAll("[data-cat]").forEach((b) => b.onclick = () => {
    tab.category = b.dataset.cat; applyFilter(tab); render();
  });
  const retry = $("#btn-retry2"); if (retry) retry.onclick = () => saveTab(tab, false);
  const reload = $("#btn-reload");
  if (reload) reload.onclick = async () => {
    if (await confirmOverlay("Reload latest PO?",
        "Pending edits move to a backup folder and the view refreshes from the PO.", "Back up edits and reload"))
      reloadLatestPo(tab);
  };
  const openFolder = $("#btn-open-folder");
  if (openFolder) openFolder.onclick = () => invoke("open_path", {path: dirOf(tab.viewPath)}).catch((e) => setStatus("failed", String(e)));
  const archives = $("#btn-archives");
  if (archives) archives.onclick = () => buildArchives(tab).catch((e) => setStatus("failed", String(e.message || e)));
  const approveAll = $("#btn-approve-all");
  if (approveAll) approveAll.onclick = async () => {
    const targets = tab.filtered.filter((r) => r.aiDraft != null);
    if (!targets.length) return;
    if (!await confirmOverlay("Setujui semua draft AI di tampilan ini?",
        `${targets.length} kalimat akan dipindahkan ke daftar siap-simpan (belum masuk PO sampai klik Save). Kalimat dengan token rusak ditandai fuzzy.`,
        `Setujui ${targets.length} kalimat`)) return;
    for (const row of targets) approveAiRowInner(tab, row);
    await saveAiDrafts(tab);
    render();
    setStatus("info", `${dirtyRows(tab).length} kalimat siap disimpan. Klik Save untuk menerapkan.`);
  };
  bindEditor(tab);
}
function bindEditor(tab){
  const row = selectedRow(tab);
  const target = $("#target");
  if (!row || !target) return;
  target.oninput = () => {
    row.target = target.value; row.dirty = true;
    const p = $("#preview");
    if (p) p.textContent = row.target.replace(/<[^>]+>/g, "") || "—";
    renderStatus();
    const save = $("#btn-save");
    const dirty = dirtyRows(tab).length;
    save.textContent = `Save (${dirty})`; save.disabled = state.busy || !tab.hash;
    renderQueue(tab);
  };
  document.querySelectorAll("[data-token]").forEach((b) => b.onclick = () => insertToken(tab, b.dataset.token));
  const copy = $("#btn-copy-src");
  if (copy) copy.onclick = () => { row.target = row.source; row.dirty = true; render(); };
  const next = $("#btn-save-next");
  if (next) next.onclick = () => saveTab(tab, true);
  const aiDraft = $("#ai-draft");
  if (aiDraft) aiDraft.oninput = () => { row.aiDraft = aiDraft.value; };
  const aiApprove = $("#ai-approve");
  if (aiApprove) aiApprove.onchange = () => {
    if (!aiApprove.checked) return;
    if (aiDraft) row.aiDraft = aiDraft.value;
    approveAiRow(tab, row.uid);
  };
  const aiReject = $("#ai-reject");
  if (aiReject) aiReject.onclick = () => rejectAiRow(tab, row.uid);
}
function insertToken(tab, token){
  const row = selectedRow(tab), target = $("#target");
  if (!row || !target || target.disabled) return;
  const s = target.selectionStart ?? target.value.length;
  target.value = target.value.slice(0, s) + token + target.value.slice(target.selectionEnd ?? s);
  row.target = target.value; row.dirty = true;
  target.focus(); target.selectionStart = target.selectionEnd = s + token.length;
  target.dispatchEvent(new Event("input"));
}

/* ---------- AI provider + translate ---------- */
function providerPath(){ return joinPath(state.root, "ai-provider.json"); }
async function loadProvider(){
  state.provider = {base_url:"", model:"", api_key:"", max_rpm: 0};
  try{
    if (!state.root || !inTauri || !(await exists(providerPath()))) return;
    const cfg = JSON.parse(await readText(providerPath()));
    let key = "";
    if (cfg.api_key_enc){ try{ key = await invoke("secret_unprotect", {blobHex: cfg.api_key_enc}); }catch(_){ key = ""; } }
    else key = cfg.api_key_plain || "";
    state.provider = {base_url: cfg.base_url || "", model: cfg.model || "", api_key: key || "",
                      max_rpm: Number(cfg.max_rpm) > 0 ? Number(cfg.max_rpm) : 0};
  }catch(_){ state.provider = {base_url:"", model:"", api_key:"", max_rpm: 0}; }
}
async function saveProviderCfg(){
  const p = state.provider;
  let cfg = {base_url: p.base_url, model: p.model};
  if (p.max_rpm > 0) cfg.max_rpm = p.max_rpm;
  else { try{ const old = JSON.parse(await readText(providerPath())); if (old.max_rpm > 0) cfg.max_rpm = old.max_rpm; }catch(_){} }
  let note = "";
  if (p.api_key){
    try{
      cfg.api_key_enc = await invoke("secret_protect", {text: p.api_key});
    }catch(_){
      cfg.api_key_plain = p.api_key;
      note = "API key tersimpan plaintext karena DPAPI tidak tersedia.";
    }
  } else {
    // Field key kosong: pertahankan key lama, jangan terhapus tanpa sengaja.
    try{
      const old = JSON.parse(await readText(providerPath()));
      if (old.api_key_enc) cfg.api_key_enc = old.api_key_enc;
      else if (old.api_key_plain) cfg.api_key_plain = old.api_key_plain;
      if (cfg.api_key_enc || cfg.api_key_plain) note = "Key lama dipertahankan (field key kosong).";
    }catch(_){}
  }
  await writeAtomic(providerPath(), JSON.stringify(cfg, null, 2) + "\n");
  return note;
}
function showSettings(){
  const p = state.provider;
  showOverlay(`<div class="card">
    <h2>AI Provider</h2>
    <div class="field"><label for="ai-base-url">Base URL</label>
      <input id="ai-base-url" value="${esc(p.base_url)}" placeholder="https://api.openai.com/v1 atau http://localhost:11434/v1"></div>
    <div class="field"><label for="ai-api-key">API key</label>
      <div class="row ai-key-row"><input id="ai-api-key" type="password" autocomplete="off" value="${esc(p.api_key)}">
      <button id="ai-key-toggle" type="button" class="mini">Show</button></div></div>
    <div class="field"><label for="ai-model">Model</label>
      <div class="row"><select id="ai-model" aria-label="Model from server"></select>
      <input id="ai-model-manual" value="${esc(p.model)}" placeholder="atau ketik nama model"></div></div>
    <div class="actions"><button id="ai-test">Test connection</button><span id="ai-status" class="muted small" role="status"></span></div>
    <p class="muted small">API key disimpan di ai-provider.json di samping exe. Jangan bagikan file itu.</p>
    <div class="actions"><button id="ai-save" class="primary">Save</button><button id="ai-cancel">Cancel</button></div>
  </div>`);
  const status = $("#ai-status");
  const setAiStatus = (text, failed) => { status.textContent = text; status.className = "small " + (failed ? "st-fail" : "muted"); };
  $("#ai-key-toggle").onclick = () => {
    const inp = $("#ai-api-key");
    const show = inp.type === "password";
    inp.type = show ? "text" : "password";
    $("#ai-key-toggle").textContent = show ? "Hide" : "Show";
  };
  $("#ai-model").onchange = () => { if ($("#ai-model").value) $("#ai-model-manual").value = $("#ai-model").value; };
  $("#ai-cancel").onclick = hideOverlay;
  $("#ai-test").onclick = async () => {
    const base = $("#ai-base-url").value.trim();
    const key = $("#ai-api-key").value;
    if (!base){ setAiStatus("Isi Base URL dulu.", true); return; }
    setAiStatus("Menguji koneksi...", false);
    $("#ai-test").disabled = true;
    try{
      const res = await runEngine(["ai-provider", "--base-url", base, "--json"], null, 120, key);
      let out = null;
      try{ out = JSON.parse(res.stdout); }catch(_){}
      if (!out){ setAiStatus((res.stderr || res.stdout || "ai-provider gagal").slice(0, 300), true); return; }
      if (out.state !== "ready"){ setAiStatus(out.error || (out.errors || [])[0] || "ai-provider gagal", true); return; }
      const models = Array.isArray(out.models) ? out.models : [];
      const sel = $("#ai-model");
      sel.innerHTML = models.map((m) => `<option value="${esc(m)}">${esc(m)}</option>`).join("");
      const cur = $("#ai-model-manual").value.trim();
      if (models.includes(cur)) sel.value = cur;
      if (!models.length) setAiStatus("Tersambung, tapi server tidak mendukung daftar model — ketik nama model manual.", false);
      else setAiStatus(`Tersambung. ${models.length} model tersedia.`, false);
    }catch(e){ setAiStatus(String(e.message || e), true); }
    finally{ $("#ai-test").disabled = false; }
  };
  $("#ai-save").onclick = async () => {
    const base = $("#ai-base-url").value.trim();
    const key = $("#ai-api-key").value;
    const model = $("#ai-model-manual").value.trim() || $("#ai-model").value;
    state.provider = {base_url: base, model, api_key: key, max_rpm: p.max_rpm || 0};
    try{
      const note = await saveProviderCfg();
      setStatus(note ? "info" : "success", note ? "AI provider tersimpan. " + note : "AI provider tersimpan.");
    }catch(e){ setAiStatus(String(e.message || e), true); return; }
    hideOverlay(); render();
  };
}
function translateTargets(tab){
  return (tab.filtered || []).filter((r) =>
    !!r && r.status !== "no-translate" && !!String(r.source || "").trim() &&
    !String(r.target || "").trim() && r.aiDraft == null);
}
function aiDraftsPath(){ return joinPath(state.root, "work", "ai-drafts.json"); }
function pathKey(p){
  const s = String(p || "").replace(/\\/g, "/");
  const unc = /^\/+\?\/+UNC\//i.test(s) || /^\/\/[^/?]/i.test(s);
  const out = s.replace(/^\/+\?\/+UNC\/+/i, "").replace(/^\/+\?\/+/, "")
    .replace(/^\/+/, "").replace(/\/{2,}/g, "/").toLowerCase();
  return unc ? "//" + out : out;
}
async function readAiDrafts(){
  try{ return JSON.parse(await readText(aiDraftsPath())) || {}; }catch(_){ return {}; }
}
async function saveAiDrafts(tab){
  if (!inTauri || !state.root) return;
  try{
    const all = await readAiDrafts();
    const map = {};
    for (const r of tab.rows){
      if (r.aiDraft != null) map[r.uid] = {target: r.aiDraft, violations: (r.aiViolations || []).map((v) => ({code: v.code || "", detail: v.detail || ""}))};
    }
    const want = pathKey(tab.viewPath);
    for (const k of Object.keys(all || {})){
      if (k !== tab.viewPath && pathKey(k) === want) delete all[k];
    }
    if (Object.keys(map).length) all[tab.viewPath] = map;
    else delete all[tab.viewPath];
    await invoke("make_dir", {path: joinPath(state.root, "work")}).catch(() => {});
    await writeAtomic(aiDraftsPath(), JSON.stringify(all, null, 2) + "\n");
  }catch(_){}
}
async function loadAiDrafts(tab){
  if (!inTauri || !state.root) return;
  try{
    const all = await readAiDrafts();
    let map = all[tab.viewPath];
    if (!map || typeof map !== "object"){
      const want = pathKey(tab.viewPath);
      const hit = Object.keys(all || {}).find((k) => pathKey(k) === want);
      map = hit ? all[hit] : null;
    }
    if (!map || typeof map !== "object") return;
    for (const r of tab.rows){
      if (String(r.target || "").trim() || r.status === "no-translate" || !String(r.source || "").trim()) continue;
      const d = map[r.uid];
      if (d && typeof d.target === "string" && d.target.trim()){
        r.aiDraft = d.target;
        r.aiViolations = (Array.isArray(d.violations) ? d.violations : [])
          .filter((v) => v && typeof v === "object")
          .map((v) => ({code: v.code || "", detail: v.detail || ""}));
      }
    }
  }catch(_){}
}
function approveAiRowInner(tab, row){
  if (!row || row.aiDraft == null) return false;
  row.target = row.aiDraft; row.dirty = true;
  row.fuzzyPending = (row.aiViolations || []).length > 0;
  row.aiApproved = true; row.aiDraft = null; row.aiViolations = [];
  return true;
}
function approveAiRow(tab, uid){
  const row = tab.rows.find((r) => r.uid === uid);
  if (!approveAiRowInner(tab, row)) return;
  saveAiDrafts(tab);
  render();
  const dirty = dirtyRows(tab).length;
  setStatus("info", `${dirty} kalimat siap disimpan. Klik Save untuk menerapkan.`);
}
function rejectAiRow(tab, uid){
  const row = tab.rows.find((r) => r.uid === uid);
  if (!row) return;
  row.aiDraft = null; row.aiViolations = []; row.aiApproved = false;
  saveAiDrafts(tab);
  render();
}
function startAiTranslate(tab){
  if (!tab) return;
  const p = state.provider;
  if (!p.base_url || !p.model){ showSettings(); return; }
  if (state.busy) return;
  const targets = translateTargets(tab);
  if (!targets.length){ setStatus("info", "Tidak ada baris pending di tampilan ini."); return; }
  if (!tab.po || !tab.hash){ setStatus("failed", "Read-only view: no PO snapshot hash."); return; }
  const total = targets.length;
  const catLabel = tab.category && tab.category !== "All" ? tab.category : "semua kategori";
  let done = 0, warnCount = 0, stopped = false, failed = false;
  state.translate = {stop:false, done:0, total};
  showOverlay(`<div class="card"><h2>Menyiapkan draft...</h2>
    <p class="muted small">${fmt(total)} baris · ${esc(catLabel)} · model ${esc(p.model)}</p>
    <div id="tr-progress" class="num">0 / ${total}</div>
    <div class="tbar"><div id="tr-fill"></div></div>
    <div id="tr-note" class="muted small">Draft belum disimpan ke PO. Review per kalimat setelah selesai.</div>
    <div class="actions"><button id="tr-stop">Stop</button></div></div>`);
  const drawProgress = () => {
    const pr = $("#tr-progress"), fill = $("#tr-fill"), note = $("#tr-note");
    if (pr) pr.textContent = `${done} / ${total}`;
    if (fill) fill.style.width = total ? (100 * done / total) + "%" : "0";
    if (note) note.textContent = warnCount
      ? `${warnCount} draft punya token bermasalah (token?). Draft belum disimpan ke PO.`
      : "Draft belum disimpan ke PO. Review per kalimat setelah selesai.";
  };
  $("#tr-stop").onclick = () => { if (state.translate) state.translate.stop = true; };
  state.busy = true; render();
  (async () => {
    try{
      const workDir = joinPath(state.root, "work");
      await invoke("make_dir", {path: workDir}).catch(() => {});
      const uids = targets.map((r) => r.uid);
      for (let i = 0; i < uids.length; i += 10){
        const chunkUids = uids.slice(i, i + 10);
        const items = chunkUids.map((uid) => tab.rows.find((r) => r.uid === uid))
          .filter((r) => r && r.status !== "no-translate" && String(r.source || "").trim())
          .map((r) => ({uid: r.uid, source: r.source}));
        if (!items.length) continue;
        const reqPath = joinPath(workDir, "ai-req-" + guid() + ".json");
        await writeAtomic(reqPath, JSON.stringify({items}));
        let out = null;
        try{
          const args = ["ai-translate", reqPath, "--base-url", p.base_url, "--model", p.model,
            "--api-key-env", "GTRANS_API_KEY", "--source-lang", "en", "--target-lang", tab.locale,
            "--timeout", "120", "--json"];
          if (p.max_rpm > 0) args.push("--max-rpm", String(p.max_rpm));
          const res = await runEngine(args, dirOf(tab.po), 900, p.api_key);
          try{ out = JSON.parse(res.stdout); }catch(_){ out = null; }
          if (!out){
            failed = true;
            setStatus("failed", (res.stderr || res.stdout || "ai-translate gagal").slice(0, 300));
          }
        }catch(e){ failed = true; setStatus("failed", String(e.message || e)); }
        finally{ await invoke("remove_file", {path: reqPath}).catch(() => {}); }
        if (failed) break;
        // Provider membatasi request/menit: pelajari batasnya dan pakai untuk chunk berikutnya.
        if (out.max_rpm > 0 && out.max_rpm !== p.max_rpm){
          p.max_rpm = out.max_rpm;
          await saveProviderCfg().catch(() => {});
        }
        const partialError = out.state !== "ready" ? ((out.errors || [])[0] || out.error || "ai-translate gagal") : null;
        if (partialError) failed = true;
        for (const r of (out.results || [])){
          const row = tab.rows.find((x) => x.uid === r.uid);
          if (!row) continue;
          const target = typeof r.target === "string" ? r.target : "";
          if (!target.trim()) continue;
          const viol = (r.violations || []).filter((v) => v && v.severity === "error")
            .map((v) => ({code: v.code || "", detail: v.detail || ""}));
          row.aiDraft = target;
          row.aiViolations = viol;
          row.aiApproved = false;
          if (viol.length) warnCount++;
          done++;
        }
        if (state.translate) state.translate.done = done;
        drawProgress();
        await saveAiDrafts(tab);
        if (partialError){ setStatus("failed", partialError); break; }
        if (state.translate && state.translate.stop){ stopped = true; break; }
      }
    }catch(e){ failed = true; setStatus("failed", String(e.message || e)); }
    finally{
      state.translate = null;
      state.busy = false;
      hideOverlay();
      render();
      if (!failed){
        const msg = `AI translate: ${done} draft siap direview (${warnCount} token perlu dicek). Belum disimpan - centang yang setuju lalu Save.`;
        if (stopped) setStatus("info", "Dihentikan. " + msg);
        else setStatus("success", msg);
      }
    }
  })();
}

/* ---------- palette / shortcuts / chrome ---------- */
const COMMANDS = [
  ["Create project", () => { state.active = -1; state.tabs = state.tabs; render(); $("#src")?.focus(); }],
  ["Open view.json", resumeExisting],
  ["Find files in game (scan)", scanGame],
  ["Save", () => { const t = state.tabs[state.active]; if (t) saveTab(t, false); }],
  ["Retry save", () => { const t = state.tabs[state.active]; if (t?.pending) saveTab(t, false); }],
  ["Export game files", () => { const t = state.tabs[state.active]; if (t) exportGameFiles(t); }],
  ["AI Provider settings", showSettings],
  ["Translate with AI...", () => { const t = state.tabs[state.active]; if (!t) return; if (!state.provider.base_url || !state.provider.model) showSettings(); else startAiTranslate(t); }],
  ["Search", () => { $("#search").focus(); $("#search").select(); }],
  ["Toggle theme", toggleTheme],
];
function toggleTheme(){
  state.theme = state.theme === "dark" ? "light" : "dark";
  document.documentElement.dataset.theme = state.theme;
  localStorage.setItem("gt-theme", state.theme);
}
function showPalette(){
  let sel = 0;
  const draw = () => {
    showOverlay(`<div class="card" style="width:min(420px,100%)"><h2>Command</h2>
      ${COMMANDS.map(([label], i) => `<button class="palette-item ${i === sel ? "sel" : ""}" data-cmd="${i}">${esc(label)}</button>`).join("")}
      </div>`);
    document.querySelectorAll("[data-cmd]").forEach((b) => b.onclick = () => run(Number(b.dataset.cmd)));
  };
  const run = (i) => { hideOverlay(); COMMANDS[i][1](); };
  draw();
  const handler = (e) => {
    if ($("#overlay").classList.contains("hidden")){ document.removeEventListener("keydown", handler, true); return; }
    if (e.key === "ArrowDown"){ sel = Math.min(COMMANDS.length - 1, sel + 1); draw(); e.preventDefault(); }
    else if (e.key === "ArrowUp"){ sel = Math.max(0, sel - 1); draw(); e.preventDefault(); }
    else if (e.key === "Enter"){ document.removeEventListener("keydown", handler, true); run(sel); e.preventDefault(); }
    else if (e.key === "Escape"){ document.removeEventListener("keydown", handler, true); hideOverlay(); e.preventDefault(); }
    e.stopPropagation();
  };
  document.addEventListener("keydown", handler, true);
}
async function closeTab(i){
  const tab = state.tabs[i];
  if (!tab) return;
  if (state.busy){ setStatus("failed", "Wait for the current operation to finish."); return; }
  if (dirtyRows(tab).length || tab.pending || tab.pendingInvalid){
    if (!await confirmOverlay("Close without saving?",
        "Unsaved edits in memory are lost. Batches already written stay on disk.", "Close without saving")) return;
  }
  state.tabs.splice(i, 1);
  state.active = Math.min(state.active, state.tabs.length - 1);
  render();
}
document.addEventListener("keydown", (e) => {
  const tab = state.tabs[state.active];
  const overlayOpen = !$("#overlay").classList.contains("hidden");
  if (e.key === "Escape" && overlayOpen){ hideOverlay(); return; }
  if (overlayOpen) return;
  const mod = e.ctrlKey || e.metaKey;
  if (mod && e.key.toLowerCase() === "k"){ e.preventDefault(); showPalette(); }
  else if (mod && e.key === "Tab"){ e.preventDefault();
    if (state.tabs.length){ state.active = (state.active + 1) % state.tabs.length; render(); } }
  else if (mod && ["t","o"].includes(e.key.toLowerCase())){ e.preventDefault(); resumeExisting(); }
  else if (mod && e.key.toLowerCase() === "w"){ e.preventDefault(); if (tab) closeTab(state.active); }
  else if (mod && e.key.toLowerCase() === "e"){ e.preventDefault(); if (!state.tabs.length) $("#btn-create")?.click(); }
  else if (mod && e.key.toLowerCase() === "s"){ e.preventDefault(); if (tab) saveTab(tab, false); }
  else if (mod && e.key.toLowerCase() === "f"){ e.preventDefault(); $("#search").focus(); $("#search").select(); }
  else if (mod && e.key.toLowerCase() === "g"){ e.preventDefault(); $("#section-select").focus(); }
  else if (mod && ["1","2","3","4"].includes(e.key) && tab){ e.preventDefault();
    tab.filter = FILTERS[Number(e.key) - 1][0]; applyFilter(tab); render(); }
  else if (mod && e.key === "Enter" && tab){ e.preventDefault(); saveTab(tab, true); }
  else if (e.altKey && ["1","2","3","4"].includes(e.key) && tab){
    const row = selectedRow(tab);
    const tokens = row ? tokensOf(row.source) : [];
    const token = tokens[Number(e.key) - 1];
    if (token){ e.preventDefault(); insertToken(tab, token); }
  }
  else if (e.key === "Escape" && tab){ tab.search = ""; applyFilter(tab); render(); $("#queue")?.focus(); }
});
$("#btn-palette").onclick = showPalette;
$("#btn-theme").onclick = toggleTheme;
$("#btn-save").onclick = () => { const t = state.tabs[state.active]; if (t) saveTab(t, false); };
$("#btn-retry").onclick = () => { const t = state.tabs[state.active]; if (t) saveTab(t, false); };
$("#btn-export").onclick = () => { const t = state.tabs[state.active]; if (t) exportGameFiles(t); };
$("#btn-translate").onclick = () => { const t = state.tabs[state.active]; if (!t) return; if (!state.provider.base_url || !state.provider.model) showSettings(); else startAiTranslate(t); };
$("#btn-settings").onclick = showSettings;
let searchTimer = null;
$("#search").addEventListener("input", (e) => {
  const tab = state.tabs[state.active]; if (!tab) return;
  clearTimeout(searchTimer);
  searchTimer = setTimeout(() => { tab.search = e.target.value; applyFilter(tab); render();
    const s = $("#search"); s.focus(); s.setSelectionRange(s.value.length, s.value.length); }, 200);
});
$("#chips").onclick = (e) => {
  const b = e.target.closest("[data-filter]"); const tab = state.tabs[state.active];
  if (!b || !tab) return;
  tab.filter = b.dataset.filter; applyFilter(tab); render();
};
$("#section-select").onchange = (e) => {
  const tab = state.tabs[state.active]; if (!tab) return;
  tab.category = e.target.value; applyFilter(tab); render();
};
$("#tabstrip").onclick = (e) => {
  const close = e.target.closest("[data-close]");
  if (close){ closeTab(Number(close.dataset.close)); return; }
  const tabEl = e.target.closest("[data-tab]");
  if (tabEl){ state.active = Number(tabEl.dataset.tab); render(); }
};
window.addEventListener("beforeunload", (e) => {
  if (state.tabs.some((t) => dirtyRows(t).length || t.pending)) e.preventDefault();
});

/* locale bar */
const preset = $("#locale-preset"), code = $("#locale-code");
preset.innerHTML = LOCALES.map(([c, name]) => `<option value="${c}">${name} (${c})</option>`).join("");
function syncLocale(fromPreset){
  if (fromPreset) state.locale = preset.value;
  else {
    const typed = code.value.trim();
    const match = LOCALES.find(([c]) => c.toLowerCase() === typed.toLowerCase());
    state.locale = match ? match[0] : typed;
  }
  preset.value = LOCALES.some(([c]) => c === state.locale) ? state.locale : preset.value;
  code.value = state.locale;
  localStorage.setItem("gt-locale", state.locale);
  if (inTauri && state.root) writeAtomic(joinPath(state.root, "target-locale.txt"), state.locale).catch(() => {});
  $("#locale-hint").textContent = validLocale(state.locale)
    ? "Used for new projects." : "Invalid locale code.";
}
preset.onchange = () => syncLocale(true);
code.onchange = () => syncLocale(false);
code.value = state.locale; syncLocale(false);

/* ---------- demo data (browser standalone only) ---------- */
function loadDemo(){
  const units = [
    ["h0001","Well met, Source. The magisters are on the road again.","Halo, Source. Para magister sudah turun ke jalan lagi.","translated"],
    ["h0002","Take the <b>teleporter</b> pyramid & be quick about it.","Ambil piramida <b>teleporter</b> & cepatlah.","translated"],
    ["h0003","You gained {0} experience.","","new"],
    ["h0004","Press %s to open the journal.","Tekan %s untuk membuka jurnal.","translated"],
    ["quest_01","Quest updated: The Severed Head.","Misi diperbarui: Kepala Terpenggal.","translated"],
    ["item_desc_07","Crafting recipe unlocked: {0}.","Resep kerajinan terbuka: {0}.","fuzzy"],
    ["dlg_fane_03","Fane: We have lingered here too long. The Voidwoken are stirring.","","new"],
    ["menu_save","Save game","Simpan permainan","translated"],
    ["sys_error_2","This lock is too complex for your skills.","","new"],
    ["h0012","Resting restores Source and clears most status effects.","Beristirahat memulihkan Source dan menghapus sebagian besar efek status.","translated"],
  ].map(([uid, source, target, status]) => ({uid, source, target, status, flags:[]}));
  const doc = {schema:2, po:"demo/project.po", po_sha256:"0".repeat(64), locale:"id",
    total:units.length, translated:units.filter(u=>u.status==="translated").length,
    fuzzy:1, pending:units.filter(u=>u.status==="new").length, units};
  const tab = parseView(JSON.stringify(doc), "demo/view.json");
  tab.status = {kind:"info", text:"Demo data (browser). Engine actions need the Tauri app."};
  applyFilter(tab);
  state.tabs.push(tab); state.active = 0;
}

/* ---------- boot ---------- */
(async () => {
  render();
  if (!inTauri){ loadDemo(); render(); return; }
  invoke("build_info").then((v) => { $("#build-info").textContent = v; }).catch(() => {});
  try{
    state.root = await invoke("portable_root");
    await loadProvider();
    await invoke("make_dir", {path: joinPath(state.root, "work")}).catch(() => {});
    const localeFile = joinPath(state.root, "target-locale.txt");
    if (await exists(localeFile)){
      const saved = (await readText(localeFile)).trim();
      if (validLocale(saved)){ state.locale = saved; code.value = saved; syncLocale(false); }
    }
    const arg = await invoke("startup_view_arg");
    const candidates = arg ? [arg] : [joinPath(state.root, "work/view.json"),
      joinPath(state.root, "view.json"), "work/view.json", "view.json"];
    for (const c of candidates){
      if (await exists(c)){ await openView(c); return; }
    }
    const engine = await invoke("engine_path");
    if (!engine) setStatus("failed", "gtrans engine not found. Put gtrans on PATH or set GTRANS_ENGINE.");
  }catch(e){ setStatus("failed", String(e.message || e)); }
})();
