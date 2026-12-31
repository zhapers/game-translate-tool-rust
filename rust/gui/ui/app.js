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
  ["ko","Korean"],["ar","Arabic"],
  ["en-US","English (US)"],["en-GB","English (UK)"],["es-419","Spanish (Latin America)"],["pt","Portuguese"],
  ["zh-Hant","Chinese (Traditional)"],
  ["cs","Czech"],["sk","Slovak"],["hu","Hungarian"],["ro","Romanian"],["uk","Ukrainian"],["bg","Bulgarian"],
  ["sr","Serbian"],["hr","Croatian"],["el","Greek"],["sv","Swedish"],["da","Danish"],["fi","Finnish"],
  ["nb","Norwegian"],["ca","Catalan"],
  ["fa","Persian"],["ur","Urdu"],["he","Hebrew"],["hi","Hindi"],["bn","Bengali"],
  ["ta","Tamil"],["te","Telugu"],["ml","Malayalam"],
  ["jv","Javanese"],["su","Sundanese"],["fil","Filipino"],["ms","Malay"],["my","Burmese"],["km","Khmer"],
  ["lo","Lao"]];
const STATUS_LABEL = {new:"Menunggu", translated:"Selesai", fuzzy:"Fuzzy", "no-translate":"Dilewati", "empty-source":"Sumber kosong"};
const FILTERS = [["all","Semua"],["new","Menunggu"],["translated","Selesai"],["fuzzy","Fuzzy"]];

const state = {
  tabs: [], active: -1, theme: localStorage.getItem("gt-theme") || "dark",
  locale: localStorage.getItem("gt-locale") || "id", busy: false,
  shellStatus: {kind:"info", text:"Buat proyek terjemahan, lanjutkan view.json yang ada, atau pindai folder game."},
  create: {source:"", workspace:"", unpack:true},
  provider: {base_url:"", model:"", api_key:"", max_rpm: 0, instruction: ""}, translate: null,
  translateLast: null,
};
document.documentElement.dataset.theme = state.theme;

/* ---------- bridge ---------- */
async function readText(p){ return invoke("read_text", {path:p}); }
async function writeAtomic(p, c){ return invoke("write_text_atomic", {path:p, content:c}); }
async function exists(p){ return inTauri ? invoke("path_exists", {path:p}) : false; }
async function runEngine(args, cwd, timeoutSecs, apiKey = null, cancelKey = null){
  if (!inTauri) throw new Error("Engine butuh aplikasi Tauri (mode demo browser).");
  return invoke("run_engine", {args, cwd: cwd || null, timeoutSecs, apiKey: apiKey || null, cancelKey: cancelKey || null});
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
  badge.textContent = {info:"Info", working:"Berjalan", success:"Berhasil", failed:"Gagal"}[s.kind] || "Info";
  badge.className = "badge " + s.kind;
  $("#status-text").textContent = s.text;
  $("#statusbar").className = s.kind === "success" ? "ok" : s.kind === "failed" ? "fail" : "";
  const dirty = tab ? dirtyRows(tab).length : 0;
  const dc = $("#dirty-count");
  dc.textContent = dirty ? `${dirty} perubahan belum disimpan` : "";
  dc.classList.toggle("hidden", !dirty);
  renderLiveTranslate();
}
function renderLiveTranslate(){
  const el = $("#translate-status");
  if (!el) return;
  const tr = state.translate || state.translateLast;
  if (!tr){
    el.textContent = ""; el.classList.add("hidden");
    return;
  }
  const pct = tr.total ? Math.round(100 * tr.done / tr.total) : 0;
  let label;
  if (tr.phase === "running"){
    label = tr.stop ? `AI menghentikan... ${fmt(tr.done)}/${fmt(tr.total)}` : `AI ${fmt(tr.done)}/${fmt(tr.total)} (${pct}%)`;
  } else if (tr.phase === "failed"){
    label = `AI gagal: ${fmt(tr.done)}/${fmt(tr.total)}`;
  } else if (tr.phase === "stopped"){
    label = `AI dihentikan: ${fmt(tr.done)}/${fmt(tr.total)}`;
  } else {
    label = `Draft AI siap: ${fmt(tr.done)}`;
  }
  el.textContent = label;
  el.classList.remove("hidden");
  el.title = tr.phase === "running" ? "Klik untuk membuka progres terjemahan" : "Klik untuk membuka ringkasan terjemahan terakhir";
}

/* ---------- tab model ---------- */
function dirtyRows(tab){ return tab.rows.filter((r) => r.dirty); }
function tabTitle(tab){ return `${baseOf(dirOf(tab.viewPath))}/${baseOf(tab.viewPath)}`; }
function parseView(text, viewPath){
  const doc = JSON.parse(text);
  if (!doc || typeof doc !== "object" || doc.schema !== 2) throw new Error("view.json harus berschema 2.");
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
    filter: "all", search: "", category: "Semua", selectedUid: rows[0]?.uid || null,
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
  return [{name:"Semua", total:tab.rows.length, done:tab.rows.filter(r=>r.status==="translated"||r.status==="fuzzy").length},
          ...order.filter((n)=>map.has(n)).map((n)=>map.get(n))];
}
function applyFilter(tab){
  const q = tab.search.trim().toLowerCase();
  tab.filtered = tab.rows.filter((r) =>
    (tab.filter === "all" || r.status === tab.filter) &&
    (tab.category === "Semua" || categoryOf(r.uid) === tab.category) &&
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
    ? {kind:"failed", text:"Perubahan tertunda tidak konsisten dan perlu ditinjau. Muat ulang PO terbaru untuk mencadangkannya."}
    : tab.pending
    ? {kind:"info", text:`${tab.pending.remaining.length} perubahan tertunda dipulihkan. Klik Coba simpan ulang, atau muat ulang PO terbaru.`}
    : !tab.hash
    ? {kind:"info", text:"Hanya baca: view ini tidak punya hash snapshot po_sha256."}
    : {kind:"success", text:`Siap diedit. Jumlah baris: ${fmt(tab.rows.length)}.`};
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
  if (!edits.length){ setStatus("info", "Tidak ada yang perlu disimpan."); return; }
  if (!tab.po || !tab.hash){ setStatus("failed", "Hanya baca: tidak ada hash snapshot PO."); return; }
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
      setStatus("working", `Menyimpan perubahan... ${completed + chunk.length} dari ${total}.`);
      const res = await runEngine(["apply-edits", tab.po, batchPath, "--view", tab.viewPath, "--json"],
                                  dirOf(tab.po), 900);
      let result = null;
      try{ result = JSON.parse(res.stdout); }catch(_){}
      if (!result || !["applied","already_applied","recovered"].includes(result.status)){
        tab.pending = {baseHash, remaining, activePath:batchPath, completed, total};
        const msg = result?.status === "stale_base"
          ? "PO berubah sejak view dibuat. Muat ulang PO terbaru; jangan ubah hash batch manual."
          : result?.status === "rejected"
          ? "Ditolak: " + (result.errors || []).map((e) => `${e.uid}: ${e.message}`).join("; ")
          : (res.stderr || res.stdout || "apply-edits gagal");
        setStatus("failed", msg);
        return;
      }
      if (result.batch_id !== batchId || result.accepted !== chunk.length ||
          !/^[0-9a-fA-F]{64}$/.test(result.po_hash || "")){
        tab.pending = {baseHash, remaining, activePath:batchPath, completed, total};
        setStatus("failed", "Hasil engine tidak terverifikasi (batch/accepted/hash). Jurnal dipertahankan.");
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
    setStatus("success", `${total} perubahan tersimpan ke proyek.`);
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
    if (res.code !== 0) throw new Error(res.stderr || res.stdout || "export-view gagal");
    const fresh = parseView(await readText(tmpView), tab.viewPath);
    if (fresh.po !== tab.po) throw new Error("View hasil muat ulang menunjuk PO lain.");
    const editsDir = joinPath(dirOf(tab.po), "edits");
    let backup = null;
    if (await exists(editsDir)){
      backup = joinPath(dirOf(tab.po), `edits-backup-${guid()}`);
      await invoke("move_path", {from:editsDir, to:backup});
    }
    await invoke("move_path", {from:tmpView, to:tab.viewPath});
    Object.assign(tab, fresh, {filter:"all", search:"", category:"Semua", pending:null, pendingInvalid:false});
    tab.backupPath = backup;
    await loadAiDrafts(tab);
    applyFilter(tab);
    setStatus("success", backup ? `PO terbaru dimuat. Perubahan lama dicadangkan ke ${backup}.` : "PO terbaru dimuat.");
  }catch(e){ setStatus("failed", String(e.message || e)); }
  finally{ state.busy = false; render(); }
}

/* ---------- create / scan / export / archives ---------- */
function validLocale(code){ return /^[A-Za-z]{2,3}(-[A-Za-z0-9]{1,8})*$/.test(code) && code.length >= 2 && code.length <= 63; }
async function createProject(reportPath){
  const {source, workspace, unpack} = state.create;
  if (!validLocale(state.locale)){ setStatus("failed", `Kode locale tidak valid: ${state.locale}`); return; }
  if (!source || !workspace){ setStatus("failed", "Pilih folder sumber dan workspace kosong dulu."); return; }
  const norm = (p) => p.replace(/\\/g, "/").toLowerCase().replace(/\/+$/, "");
  const overlaps = (a, b) => norm(a) === norm(b) || norm(a).startsWith(norm(b) + "/") ||
                             norm(b).startsWith(norm(a) + "/");
  for (const s of source.split(";").map((x) => x.trim()).filter(Boolean)){
    if (overlaps(s, workspace)){
      setStatus("failed", "Workspace harus folder kosong terpisah, bukan folder sumber atau di dalamnya. Pilih folder workspace lain.");
      return;
    }
  }
  state.busy = true; showOverlay(overlayBusy("Menyiapkan proyek", "File sumber tidak diubah. Impor menyalin teks ke workspace."));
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
      setStatus("success", `Proyek siap. ${projects.length} proyek dibuka.`);
    } else {
      showImportReport(report, res);
    }
  }catch(e){ hideOverlay(); setStatus("failed", String(e.message || e)); }
  finally{ state.busy = false; render(); }
}
function reportStats(pairs){
  return `<div class="rep-stats">${pairs.map(([k, v]) =>
    `<div class="rep-stat"><span class="k">${esc(k)}</span><span class="v num">${esc(v)}</span></div>`).join("")}</div>`;
}
function reportList(title, items, kind){
  if (!items.length) return "";
  return `<div class="rep-section"><h3>${esc(title)} <span class="count">${items.length}</span></h3>
    <ul class="rep-list">${items.map((it) =>
      `<li class="${kind}"><span class="p">${esc(it.path)}</span><span class="r">${esc(it.reason)}</span></li>`).join("")}</ul></div>`;
}
function showImportReport(report, res){
  const projects = report.projects || [], skipped = report.skipped || [], errors = report.errors || [];
  const limits = report.limits_reached || [];
  const ready = report.state === "ready";
  const stderr = res && res.stderr ? String(res.stderr).trim() : "";
  const canOpen = ready && projects.length && !errors.length && !limits.length;
  let guide;
  if (canOpen){
    guide = "Teks game berhasil diimpor. Klik Buka teks hasil impor untuk mulai menerjemahkan.";
  } else if (!ready && !projects.length && errors.length){
    guide = "Tidak ada teks yang bisa diterjemahkan. Pastikan folder berisi file .lua/.po/.json/.csv yang didukung, lalu coba pindai ulang.";
  } else if (!ready){
    guide = "Impor belum selesai. Periksa daftar error di bawah, perbaiki sumbernya, lalu coba lagi.";
  } else if (limits.length){
    guide = "Sebagian isi tidak diimpor karena batas tercapai. Lihat daftar batas di bawah.";
  } else if (skipped.length){
    guide = "Sebagian file dilewati, sisanya siap dibuka dan diterjemahkan.";
  } else {
    guide = "Proyek siap. Klik Buka teks hasil impor.";
  }
  if (report.archive_export_requires_repack) guide += " Ekspor archive nanti butuh repack.";
  showOverlay(`<div class="card modal-report" role="dialog" aria-modal="true" aria-labelledby="ov-title">
    <div class="card-head">
      <div class="titles">
        <h2 id="ov-title">Hasil impor proyek</h2>
        <p class="sub">Laporan operasi impor folder game</p>
      </div>
      <button class="x-close" type="button" data-close aria-label="Tutup" title="Tutup (Esc)"><i class="fi fi-sr-cross" aria-hidden="true"></i></button>
    </div>
    <div class="card-body">
      <div class="rep-head">
        <span class="rep-badge ${ready ? "ok" : "bad"}"><span class="dot"></span>${ready ? "Berhasil" : "Gagal"}</span>
        <span class="muted small">Status: <code>${esc(report.state)}</code></span>
      </div>
      ${reportStats([["Proyek", fmt(projects.length)], ["File dilewati", fmt(skipped.length)],
        ["Error", fmt(errors.length)], ["Batas tercapai", fmt(limits.length)]])}
      ${projects.length ? `<div class="rep-section"><h3>Proyek siap <span class="count">${projects.length}</span></h3>
        <ul class="rep-list">${projects.map((p) =>
          `<li class="ok"><span class="p">${esc(p.adapter_id)} · ${fmt(p.units)} unit · ${fmt(p.files)} file</span><span class="r">${esc(baseOf(p.view_path || "") || "view.json")}</span></li>`).join("")}</ul></div>` : ""}
      ${reportList("Error", errors, "bad")}
      ${reportList("File dilewati", skipped, "warn")}
      ${limits.length ? reportList("Batas tercapai", limits.map((l) => (typeof l === "string" ? {path:l, reason:""} : {path: l.reason || JSON.stringify(l), reason:""})), "warn") : ""}
      ${stderr ? `<div class="rep-section"><h3>Detail engine</h3><pre class="rep-pre">${esc(stderr)}</pre></div>` : ""}
      <p class="rep-guide"><i class="fi fi-sr-info" aria-hidden="true"></i><span>${esc(guide)}</span></p>
    </div>
    <div class="card-foot">
      <button id="ov-cancel" type="button" data-close>Tutup</button>
      <span class="grow"></span>
      <button id="ov-open" class="primary" type="button" ${canOpen ? "" : "disabled"}>Buka teks hasil impor</button>
    </div></div>`);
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
  state.busy = true; showOverlay(overlayBusy("Memindai folder game", "Mencari teks yang bisa diterjemahkan. Belum ada yang disalin."));
  try{
    const work = joinPath(state.root, "work", "scan-" + guid().slice(0, 8));
    await invoke("make_dir", {path:work});
    const reportPath = joinPath(work, "scan-report.json");
    const res = await runEngine(["scan", folder, "--out", reportPath], work, 420);
    const report = JSON.parse(await readText(reportPath));
    if (report.schema_version !== 1) throw new Error("Schema laporan scan harus 1.");
    showScanConfirm(folder, work, report, res);
  }catch(e){ hideOverlay(); setStatus("failed", String(e.message || e)); }
  finally{ state.busy = false; render(); }
}
function showScanConfirm(folder, work, report, res){
  const cands = (report.candidates || []).map((c) => ({...c,
    include: !!c.adapter_id && (c.role === "primary" || c.role === "supplemental")}));
  const incomplete = report.inventory_complete === false;
  const selectedCount = () => cands.filter((c) => c.include).length;
  const renderList = () => cands.map((c, i) => `<div class="scan-row ${c.include ? "on" : "off"}">
      <span class="p" title="${esc(c.rel_path)}">${esc(c.rel_path)}${c.container ? `<small>dalam ${esc(c.container)}</small>` : ""}</span>
      <span class="tag">${esc(c.adapter_id || "tanpa pembaca")}</span>
      <span class="num n">${c.n_entries == null ? "?" : fmt(c.n_entries)}</span>
      <button type="button" class="toggle ${c.include ? "on" : ""}" data-i="${i}" aria-pressed="${c.include}"
        ${c.adapter_id ? "" : "disabled"} title="${c.include ? "Klik untuk melewati file ini" : "Klik untuk menyertakan file ini"}">
        ${c.include ? "Disertakan" : "Dilewati"}</button>
    </div>`).join("") || `<div class="scan-empty">Tidak ada kandidat file teks di folder ini.</div>`;
  const renderSummary = () => `${fmt(selectedCount())} dari ${fmt(cands.length)} file dipilih · ${fmt(report.files_visited)} file dikunjungi · ${fmt(report.containers_opened)} container`;
  const guide = incomplete
    ? "Pemindaian berhenti sebelum selesai, jadi daftar ini belum lengkap. Jalankan pindai ulang sebelum memulai."
    : selectedCount()
      ? "Pilih file yang mau diterjemahkan, lalu klik Mulai."
      : "Tidak ada file yang dipilih. Aktifkan minimal satu file untuk melanjutkan.";
  showOverlay(`<div class="card modal-scan" role="dialog" aria-modal="true" aria-labelledby="ov-title">
    <div class="card-head">
      <div class="titles">
        <h2 id="ov-title">${incomplete ? "Pemindaian berhenti sebelum selesai" : "Pilih file untuk diterjemahkan"}</h2>
        <p class="sub" id="scan-summary">${renderSummary()}</p>
      </div>
      <button class="x-close" type="button" data-close aria-label="Tutup" title="Tutup (Esc)"><i class="fi fi-sr-cross" aria-hidden="true"></i></button>
    </div>
    <div class="card-body">
      <p class="guide ${incomplete ? "warn" : ""}"><i class="fi fi-sr-info" aria-hidden="true"></i><span>${esc(guide)}</span></p>
      <div class="scan-table" id="scan-list" role="table" aria-label="Kandidat file teks">
        <div class="scan-head" role="row"><span role="columnheader">File</span><span role="columnheader">Adapter</span><span role="columnheader" class="num">Entri</span><span role="columnheader">Status</span></div>
        <div class="scan-body" role="rowgroup">${renderList()}</div>
      </div>
    </div>
    <div class="card-foot">
      <button id="ov-cancel" type="button" data-close>Batal</button>
      <span class="grow"></span>
      ${incomplete ? "" : `<button id="ov-start" class="primary" type="button" ${selectedCount() ? "" : "disabled"}>Mulai</button>`}
    </div></div>`);
  $("#scan-list").onclick = (e) => {
    const b = e.target.closest("button[data-i]"); if (!b) return;
    const idx = Number(b.dataset.i);
    const c = cands[idx]; c.include = !c.include;
    const body = document.querySelector("#scan-list .scan-body");
    body.innerHTML = renderList();
    $("#scan-summary").textContent = renderSummary();
    const start = $("#ov-start"); if (start) start.disabled = !selectedCount();
    const again = body.querySelector(`button[data-i="${idx}"]`); if (again) again.focus();
  };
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
  if (!tab.po || dirtyRows(tab).length || tab.pending){ setStatus("failed", "Simpan semua perubahan sebelum ekspor."); return; }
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
        throw new Error(`Folder ekspor tumpang tindih dengan sumber yang dilindungi: ${protectedPath}`);
    }
    const res = await runEngine(["apply", tab.po, "-o", out, "--json"], dirOf(tab.po), 900);
    if (res.code !== 0) throw new Error(res.stderr || res.stdout || "apply gagal");
    let n = "";
    try{ n = `${fmt(JSON.parse(res.stdout).files_written)} file. `; }catch(_){}
    setStatus("success", `Diekspor ke ${out}. ${n}Cadangkan file game sebelum menyalin hasil ini.`);
  }catch(e){ setStatus("failed", String(e.message || e)); }
  finally{ state.busy = false; render(); }
}
async function buildArchives(tab){
  const metaPath = tab.po.replace(/\.po$/i, ".meta.json");
  const meta = JSON.parse(await readText(metaPath));
  const workspace = meta.import_workspace;
  if (!workspace) throw new Error("Tidak ada workspace impor di meta proyek.");
  const out = await pickDir();
  if (!out) return;
  state.busy = true; showOverlay(overlayBusy("Membangun archive", "Mengemas ulang archive terjemahan. Bisa memakan waktu."));
  try{
    const res = await runEngine(["build-archives", workspace, "--out", out], null, 900);
    let report = {};
    try{ report = JSON.parse(res.stdout); }catch(_){}
    showOverlay(archiveReportHtml(out, report, res));
  }catch(e){ hideOverlay(); setStatus("failed", String(e.message || e)); }
  finally{ state.busy = false; render(); }
}
function archiveReportHtml(out, report, res){
  const archives = report.archives || [], warnings = report.warnings || [], errors = report.errors || [];
  const ok = res.code === 0 && report.state !== "failed" && !errors.length;
  const stateLabel = report.state || String(res.code);
  const guide = ok
    ? "Archive selesai dibuat. Salin hasil ke folder game setelah mencadangkan file lama."
    : "Archive gagal dibuat lengkap. Periksa error di bawah, lalu ulangi setelah sumbernya diperbaiki.";
  return `<div class="card modal-report" role="dialog" aria-modal="true" aria-labelledby="ov-title">
      <div class="card-head">
        <div class="titles">
          <h2 id="ov-title">Hasil build archive</h2>
          <p class="sub">${esc(out)}</p>
        </div>
        <button class="x-close" type="button" data-close aria-label="Tutup" title="Tutup (Esc)"><i class="fi fi-sr-cross" aria-hidden="true"></i></button>
      </div>
      <div class="card-body">
        <div class="rep-head">
          <span class="rep-badge ${ok ? "ok" : "bad"}"><span class="dot"></span>${ok ? "Berhasil" : "Gagal"}</span>
          <span class="muted small">Status: <code>${esc(stateLabel)}</code></span>
        </div>
        ${reportStats([["Archive", fmt(archives.length)], ["Peringatan", fmt(warnings.length)], ["Error", fmt(errors.length)]])}
        ${archives.length ? `<div class="rep-section"><h3>Archive dibuat <span class="count">${archives.length}</span></h3>
          <ul class="rep-list">${archives.map((a) =>
            `<li class="ok"><span class="p">${esc(a.path)}</span><span class="r">${esc(a.format || "")} · ${fmt(a.members)} entri</span></li>`).join("")}</ul></div>` : ""}
        ${reportList("Error", errors.map((w) => (typeof w === "string" ? {path:w, reason:""} : {path: w.path || "", reason: w.reason || JSON.stringify(w)})), "bad")}
        ${reportList("Peringatan", warnings.map((w) => (typeof w === "string" ? {path:w, reason:""} : {path: w.path || "", reason: w.reason || JSON.stringify(w)})), "warn")}
        <p class="rep-guide"><i class="fi fi-sr-info" aria-hidden="true"></i><span>${esc(guide)}</span></p>
        <p class="muted small note">Hanya rebuild ZIP/Unreal penuh. Tanpa dukungan Oodle, encrypted, signed, IoStore, atau BA2.</p>
      </div>
      <div class="card-foot">
        <span class="grow"></span>
        <button id="ov-cancel" class="primary" type="button" data-close>Tutup</button>
      </div></div>`;
}

/* ---------- overlay ---------- */
let lastFocus = null;
function focusables(root){
  return [...root.querySelectorAll('button:not([disabled]),[href],input:not([disabled]),select:not([disabled]),textarea:not([disabled]),[tabindex]:not([tabindex="-1"])')]
    .filter((el) => el.offsetParent !== null);
}
function showOverlay(html){
  const o = $("#overlay");
  const wasHidden = o.classList.contains("hidden");
  if (wasHidden && document.activeElement && document.activeElement !== document.body) lastFocus = document.activeElement;
  o.innerHTML = html; o.classList.remove("hidden");
  o.onclick = (e) => {
    if (e.target.closest("[data-close]")){ hideOverlay(); return; }
    if (e.target === o) hideOverlay();
  };
  const card = o.querySelector(".card");
  if (card && !card.contains(document.activeElement)){
    const target = card.querySelector("[data-autofocus]")
      || card.querySelector(".card-body input:not([disabled]),.card-body select:not([disabled]),.card-body textarea:not([disabled]),.card-body button:not([disabled])")
      || card.querySelector("button:not([disabled])") || card;
    if (target === card && !card.hasAttribute("tabindex")) card.tabIndex = -1;
    target.focus();
  }
}
function hideOverlay(){
  const o = $("#overlay");
  if (o.classList.contains("hidden")) return;
  o.classList.add("hidden"); o.innerHTML = ""; o.onclick = null;
  const back = lastFocus; lastFocus = null;
  if (back && document.contains(back) && typeof back.focus === "function") back.focus();
}
document.addEventListener("keydown", (e) => {
  const o = $("#overlay");
  if (o.classList.contains("hidden")) return;
  if (e.key === "Tab"){
    const card = o.querySelector(".card"); if (!card) return;
    const f = focusables(card);
    if (!f.length){ e.preventDefault(); return; }
    const first = f[0], last = f[f.length - 1], a = document.activeElement;
    if (e.shiftKey && (a === first || !card.contains(a))){ e.preventDefault(); last.focus(); }
    else if (!e.shiftKey && (a === last || !card.contains(a))){ e.preventDefault(); first.focus(); }
  }
});
function overlayBusy(title, copy){
  return `<div class="card modal-busy" role="dialog" aria-modal="true" aria-labelledby="ov-title">
    <div class="card-body">
      <div class="busy-head"><span class="spinner" aria-hidden="true"></span><div><h2 id="ov-title">${esc(title)}</h2><p class="muted">${esc(copy)}</p></div></div>
      <div class="spin"><i></i></div>
    </div></div>`;
}
function confirmOverlay(title, copy, confirmLabel){
  return new Promise((resolve) => {
    showOverlay(`<div class="card modal-confirm" role="alertdialog" aria-modal="true" aria-labelledby="ov-title" aria-describedby="ov-desc">
      <div class="card-head"><div class="titles"><h2 id="ov-title">${esc(title)}</h2></div></div>
      <div class="card-body"><p id="ov-desc" class="confirm-copy">${esc(copy)}</p></div>
      <div class="card-foot">
        <button id="ov-no" type="button" data-autofocus>Batal</button>
        <span class="grow"></span>
        <button id="ov-yes" class="primary" type="button">${esc(confirmLabel)}</button>
      </div></div>`);
    const done = (v) => { hideOverlay(); resolve(v); };
    $("#ov-no").onclick = () => done(false);
    $("#ov-yes").onclick = () => done(true);
    $("#ov-no").focus();
  });
}

/* ---------- render ---------- */
function render(){
  const tab = state.tabs[state.active];
  $("#locale-bar").classList.toggle("hidden", state.tabs.length > 0);
  $("#toolbar").classList.toggle("hidden", !tab);
  $("#tabstrip").classList.toggle("hidden", !state.tabs.length);
  $("#tab-title").textContent = tab ? `${tabTitle(tab)} · ${tab.locale}` : "Belum ada proyek terbuka";
  const c = tab ? counts(tab) : {total:0, translated:0, fuzzy:0, pending:0};
  $("#progress-fill").style.width = c.total ? (100 * (c.translated + c.fuzzy) / c.total) + "%" : "0";
  if (tab){
    const chipCounts = {all:c.total, new:c.pending, translated:c.translated, fuzzy:c.fuzzy};
    $("#chips").innerHTML = FILTERS.map(([key, label]) =>
      `<button type="button" data-filter="${key}" class="${tab.filter === key ? "on" : ""}" aria-pressed="${tab.filter === key}">${label}<span class="n">${fmt(chipCounts[key])}</span></button>`).join("");
    const dirty = dirtyRows(tab).length;
    const save = $("#btn-save");
    save.querySelector("span").textContent = dirty ? `Simpan (${dirty})` : "Simpan";
    save.disabled = state.busy || (!dirty && !tab.pending) || !tab.hash;
    save.title = dirty ? `Simpan ${dirty} perubahan ke proyek (Ctrl+S)` : "Tidak ada perubahan untuk disimpan (Ctrl+S)";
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
    $("#category-wrap").classList.toggle("hidden", cats.length <= 2);
    sel.innerHTML = cats.map((x) => `<option value="${esc(x.name)}" ${x.name === tab.category ? "selected" : ""}>${esc(x.name)}</option>`).join("");
  } else {
    $("#section-select").classList.add("hidden");
    $("#category-wrap").classList.add("hidden");
    $("#btn-translate").classList.add("hidden");
    $("#btn-translate").disabled = true;
    $("#chips").innerHTML = "";
  }
  $("#tabstrip").innerHTML = state.tabs.map((t, i) =>
    `<div class="tab ${i === state.active ? "on" : ""}" data-tab="${i}" title="${esc(t.viewPath)}">
       ${dirtyRows(t).length ? '<span class="dot" title="Ada perubahan belum disimpan">•</span>' : ""}<span class="ellipsis">${esc(tabTitle(t))}</span>
       <span class="muted">${esc(t.locale)}</span><button class="x" type="button" data-close="${i}" aria-label="Tutup tab">×</button></div>`).join("");
  $("#main").innerHTML = tab ? workbenchHtml(tab) : emptyHtml();
  if (tab) bindWorkbench(tab); else bindEmpty();
  renderStatus();
}
function emptyHtml(){
  const c = state.create;
  return `<div class="empty"><div class="empty-inner">
    <div class="empty-head">
      <h1>Buat proyek terjemahan</h1>
      <p class="muted">Pilih teks game, tentukan workspace kosong, lalu tinjau dan edit terjemahan di sini. File sumber tidak pernah diubah.</p>
    </div>
    <div class="field"><label for="src">Folder atau file sumber</label>
      <div class="row"><input id="src" value="${esc(c.source)}" placeholder="Folder game, atau file dipisah ;">
      <button id="src-folder" type="button">Pilih folder</button><button id="src-files" type="button">Pilih file</button></div></div>
    <div class="field"><label for="ws">Workspace kosong</label>
      <div class="row"><input id="ws" value="${esc(c.workspace)}" placeholder="Folder kosong baru untuk proyek">
      <button id="ws-browse" type="button">Telusuri</button></div></div>
    <label class="check"><input type="checkbox" id="unpack" ${c.unpack ? "checked" : ""}>
      Bongkar archive yang didukung</label>
    <div class="actions">
      <button id="btn-create" class="primary" type="button" ${state.busy ? "disabled" : ""}>Buat proyek</button>
      <button id="btn-resume" type="button">Lanjutkan yang ada</button>
      <button id="btn-scan" type="button">Cari file di folder game</button>
    </div>
    <p class="hint">Belum tahu file mana yang berisi teks? Klik Cari file di folder game untuk memindai dulu.</p></div></div>`;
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
    <div class="wb-group">
      <select id="layout" aria-label="Tata letak" title="Tata letak workbench">
        ${[["focus","Fokus"],["split","Split"],["dock","Dock"]].map(([v,l]) =>
          `<option value="${v}" ${tab.layout === v ? "selected" : ""}>${l}</option>`).join("")}
      </select>
      <span class="wb-meta">Target proyek: <strong>${esc(tab.locale)}</strong></span>
      <span class="prog num" title="Progres terjemahan">${fmt(c.translated + c.fuzzy)} / ${fmt(c.total)} · ${pct1(c.translated + c.fuzzy, c.total)}</span>
    </div>
    <div class="wb-group wb-right">
      ${draftCount ? `<span class="muted draft-count">${draftCount} draft AI</span>` : ""}
      ${visibleDrafts ? `<button id="btn-approve-all" type="button" title="Setujui semua draft AI di tampilan ini">Setujui semua (${visibleDrafts})</button>` : ""}
      <button id="btn-drawer" type="button" class="ghost" aria-expanded="${tab.drawer}">${tab.drawer ? "Sembunyikan proyek" : "Proyek / agen"}</button>
    </div>
  </div>
  ${tab.pending || tab.pendingInvalid ? `<div class="banner" role="status">
      <span>${tab.pendingInvalid ? "Perubahan tertunda tidak konsisten dan perlu ditinjau." :
        `${tab.pending.remaining.length} perubahan tertunda belum diterapkan ke PO.`}</span>
      <span class="spacer"></span>
      ${tab.pending ? `<button id="btn-retry2" class="primary" type="button">Coba simpan ulang</button>` : ""}
      <button id="btn-reload" type="button">Muat ulang PO terbaru...</button></div>` : ""}
  ${tab.drawer ? `<div class="drawer">
      <div class="path">Folder kerja: ${esc(dirOf(tab.viewPath))}</div>
      <div class="path">PO: ${esc(tab.po || "(tidak ada)")}</div>
      ${tab.backupPath ? `<div class="path">Cadangan pemulihan: ${esc(tab.backupPath)}</div>` : ""}
      <label class="muted" for="agent-prompt">Prompt agen eksternal (CLI)</label>
      <textarea id="agent-prompt" readonly>${esc(agentPrompt(tab))}</textarea>
      <div class="actions">
        <button id="btn-open-folder" type="button">Buka di Explorer</button>
        <button id="btn-archives" type="button">Bangun archive...</button>
      </div></div>` : ""}
  <div class="workbench ${tab.layout === "split" ? "split" : ""}">
    ${showCats ? `<div class="cat-drawer">${cats.map((x) =>
      `<button class="cat ${x.name === tab.category ? "on" : ""}" data-cat="${esc(x.name)}">
        ${esc(x.name)} <span class="muted num">${fmt(x.done)}/${fmt(x.total)}</span>
        <span class="bar"><i style="width:${x.total ? 100 * x.done / x.total : 0}%"></i></span></button>`).join("")}</div>` : ""}
    <div class="queue-wrap"><div class="queue" id="queue" tabindex="0" aria-label="Unit terjemahan">
      <div class="queue-inner" id="queue-inner"></div></div></div>
    <div class="editor" id="editor">${editorHtml(tab, row)}</div>
  </div>`;
}
function tokensOf(source){
  return [...new Set(source.match(/\{[^}]*\}|%\d*\$?[sdif]|<[^>]+>/g) || [])];
}
function editorHtml(tab, row){
  if (!row) return `<div class="no-data"><strong>Tidak ada data di tab ini</strong>
    <span>${esc(tab.status.text)}</span></div>`;
  const locked = editLocked(tab, row);
  const tokens = tokensOf(row.source);
  const preview = row.target.replace(/<[^>]+>/g, "");
  const hasDraft = row.aiDraft != null;
  const draftViolations = (row.aiViolations || []).map((v) =>
    `<div class="ai-warn">${esc(v.code || "violation")}: ${esc(v.detail || "")}</div>`).join("");
  return `
    <div class="ed-head">
      <strong>Studio terjemahan</strong><span class="uid">${esc(row.uid)}</span>
      <span class="st ${STATUS_LABEL[row.status] ? row.status : "other"}">${esc(STATUS_LABEL[row.status] || row.status)}</span>
      ${row.dirty ? '<span class="unsaved">Belum disimpan</span>' : ""}
    </div>
    <label>Teks sumber</label>
    <div class="srcbox">${esc(row.source) || '<span class="muted">(kosong)</span>'}</div>
    ${hasDraft ? `<div class="ai-review">
      <label for="ai-draft">Draft AI (belum disimpan)</label>
      <textarea id="ai-draft" placeholder="Draft AI">${esc(row.aiDraft)}</textarea>
      ${draftViolations}
      <div class="actions">
        <label class="check"><input type="checkbox" id="ai-approve" ${row.aiApproved ? "checked" : ""}> Setujui kalimat ini</label>
        <span class="spacer"></span>
        <button id="ai-reject" type="button">Tolak draft</button>
      </div>
    </div>` : ""}
    <label for="target">Terjemahan ${locked ? "(terkunci)" : "(draft sampai disimpan)"}</label>
    <textarea id="target" ${locked ? "disabled" : ""} placeholder="Belum diterjemahkan">${esc(row.target)}</textarea>
    ${tokens.length ? `<div class="tokens">${tokens.map((t, i) =>
      `<button type="button" data-token="${esc(t)}" ${locked ? "disabled" : ""} title="Sisipkan token${i < 4 ? ` (Alt+${i + 1})` : ""}">${esc(t)}</button>`).join("")}</div>` : ""}
    <div class="preview-wrap"><label for="preview">Pratinjau (perkiraan)</label>
      <div class="preview" id="preview">${esc(preview) || '<span class="muted">—</span>'}</div></div>
    <div class="actions">
      <button id="btn-copy-src" type="button" ${locked ? "disabled" : ""}>Salin sumber ke target</button>
      <span class="spacer"></span>
      <button id="btn-save-next" class="primary" type="button" ${locked || state.busy ? "disabled" : ""}>Simpan &amp; lanjut</button>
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
        ${r.dirty ? '<span class="unsaved">Belum disimpan</span>' : ""}
        <span class="st ${STATUS_LABEL[r.status] ? r.status : "other"}">${esc(STATUS_LABEL[r.status] || r.status)}</span>
        ${hasDraft ? `<span class="ai-tag">Draft AI</span>` : ""}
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
    if (await confirmOverlay("Muat ulang PO terbaru?",
        "Perubahan tertunda dipindahkan ke folder cadangan, lalu tampilan dimuat ulang dari PO.", "Cadangkan perubahan & muat ulang"))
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
        `${targets.length} kalimat akan dipindahkan ke daftar siap-simpan (belum masuk PO sampai klik Simpan). Kalimat dengan token rusak ditandai fuzzy.`,
        `Setujui ${targets.length} kalimat`)) return;
    for (const row of targets) approveAiRowInner(tab, row);
    await saveAiDrafts(tab);
    render();
    setStatus("info", `${dirtyRows(tab).length} kalimat siap disimpan. Klik Simpan untuk menerapkan.`);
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
    save.querySelector("span").textContent = `Simpan (${dirty})`; save.disabled = state.busy || !tab.hash;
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
  state.provider = {base_url:"", model:"", api_key:"", max_rpm: 0, instruction: ""};
  try{
    if (!state.root || !inTauri || !(await exists(providerPath()))) return;
    const cfg = JSON.parse(await readText(providerPath()));
    let key = "";
    if (cfg.api_key_enc){ try{ key = await invoke("secret_unprotect", {blobHex: cfg.api_key_enc}); }catch(_){ key = ""; } }
    else key = cfg.api_key_plain || "";
    state.provider = {base_url: cfg.base_url || "", model: cfg.model || "", api_key: key || "",
                      max_rpm: Number(cfg.max_rpm) > 0 ? Number(cfg.max_rpm) : 0,
                      instruction: typeof cfg.instruction === "string" ? cfg.instruction : ""};
  }catch(_){ state.provider = {base_url:"", model:"", api_key:"", max_rpm: 0, instruction: ""}; }
}
async function saveProviderCfg(){
  const p = state.provider;
  let cfg = {base_url: p.base_url, model: p.model};
  if (p.max_rpm > 0) cfg.max_rpm = p.max_rpm;
  else { try{ const old = JSON.parse(await readText(providerPath())); if (old.max_rpm > 0) cfg.max_rpm = old.max_rpm; }catch(_){} }
  if (p.instruction) cfg.instruction = p.instruction;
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
  showOverlay(`<div class="card modal-settings" role="dialog" aria-modal="true" aria-labelledby="ov-title">
    <div class="card-head">
      <div class="titles">
        <h2 id="ov-title">Provider AI</h2>
        <p class="sub">Ikuti langkah 1-5. Pengaturan ini dipakai tombol Terjemahkan AI.</p>
      </div>
      <button class="x-close" type="button" data-close aria-label="Tutup" title="Tutup (Esc)"><i class="fi fi-sr-cross" aria-hidden="true"></i></button>
    </div>
    <div class="card-body">
      <div class="steps">
        <section class="step">
          <span class="step-n" aria-hidden="true">1</span>
          <div class="step-body">
            <label for="ai-base-url">Base URL</label>
            <input id="ai-base-url" value="${esc(p.base_url)}" placeholder="https://api.openai.com/v1 atau http://localhost:11434/v1" autocomplete="off" spellcheck="false">
            <small class="hint">Alamat server yang kompatibel OpenAI.</small>
          </div>
        </section>
        <section class="step">
          <span class="step-n" aria-hidden="true">2</span>
          <div class="step-body">
            <label for="ai-api-key">API key</label>
            <div class="ai-key-row"><input id="ai-api-key" type="password" autocomplete="off" value="${esc(p.api_key)}" placeholder="Opsional untuk server lokal">
              <button id="ai-key-toggle" type="button" class="mini" aria-pressed="false">Tampilkan</button></div>
            <small class="hint">Kosongkan untuk mempertahankan key lama yang tersimpan.</small>
          </div>
        </section>
        <section class="step">
          <span class="step-n" aria-hidden="true">3</span>
          <div class="step-body">
            <button id="ai-test" type="button">Uji koneksi</button>
            <div id="ai-status" class="ai-status idle" role="status" aria-live="polite">Belum diuji. Klik Uji koneksi untuk memuat daftar model.</div>
          </div>
        </section>
        <section class="step">
          <span class="step-n" aria-hidden="true">4</span>
          <div class="step-body">
            <label for="ai-model">Model</label>
            <select id="ai-model" aria-label="Model dari server" disabled><option value="">Uji koneksi dulu untuk memuat model</option></select>
            <input id="ai-model-manual" value="${esc(p.model)}" placeholder="Atau ketik nama model manual" aria-label="Nama model manual" autocomplete="off" spellcheck="false">
            <small class="hint">Pilih dari daftar, atau ketik manual bila server tidak mendaftarkan model.</small>
          </div>
        </section>
        <section class="step">
          <span class="step-n" aria-hidden="true">5</span>
          <div class="step-body">
            <label for="ai-instruction">Instruksi tambahan untuk AI (opsional)</label>
            <textarea id="ai-instruction" rows="2" maxlength="4000" placeholder="mis. Pakai istilah menu game yang santai dan singkat">${esc(p.instruction || "")}</textarea>
            <small class="hint">Dikirim ke AI setiap kali Terjemahkan AI. Kosongkan untuk prompt bawaan.</small>
          </div>
        </section>
      </div>
      <p class="note"><i class="fi fi-sr-shield" aria-hidden="true"></i><span>API key disimpan di <code>ai-provider.json</code> di samping exe. Jangan bagikan file itu.</span></p>
    </div>
    <div class="card-foot">
      <button id="ai-cancel" type="button" data-close>Batal</button>
      <span class="grow"></span>
      <button id="ai-save" class="primary" type="button">Simpan</button>
    </div></div>`);
  const status = $("#ai-status");
  const setAiStatus = (text, stateName) => { status.textContent = text; status.className = "ai-status " + (stateName || "idle"); };
  const setModelOptions = (models) => {
    const sel = $("#ai-model");
    if (!models.length){
      sel.innerHTML = `<option value="">Server tidak mendaftarkan model — ketik manual</option>`;
      sel.disabled = true;
      return;
    }
    sel.innerHTML = models.map((m) => `<option value="${esc(m)}">${esc(m)}</option>`).join("");
    sel.disabled = false;
    const cur = $("#ai-model-manual").value.trim();
    if (models.includes(cur)) sel.value = cur;
  };
  if (p.model && p.base_url) setModelOptions([p.model]);
  $("#ai-key-toggle").onclick = () => {
    const inp = $("#ai-api-key");
    const show = inp.type === "password";
    inp.type = show ? "text" : "password";
    $("#ai-key-toggle").textContent = show ? "Sembunyikan" : "Tampilkan";
    $("#ai-key-toggle").setAttribute("aria-pressed", String(show));
  };
  $("#ai-model").onchange = () => { if ($("#ai-model").value) $("#ai-model-manual").value = $("#ai-model").value; };
  $("#ai-test").onclick = async () => {
    const base = $("#ai-base-url").value.trim();
    const key = $("#ai-api-key").value;
    if (!base){ setAiStatus("Isi Base URL dulu, lalu uji lagi.", "fail"); $("#ai-base-url").focus(); return; }
    setAiStatus("Menguji koneksi...", "idle");
    $("#ai-test").disabled = true;
    try{
      const res = await runEngine(["ai-provider", "--base-url", base, "--json"], null, 120, key);
      let out = null;
      try{ out = JSON.parse(res.stdout); }catch(_){}
      if (!out){ setAiStatus((res.stderr || res.stdout || "ai-provider gagal").slice(0, 300), "fail"); return; }
      if (out.state !== "ready"){ setAiStatus(out.error || (out.errors || [])[0] || "ai-provider gagal", "fail"); return; }
      const models = Array.isArray(out.models) ? out.models : [];
      setModelOptions(models);
      if (!models.length) setAiStatus("Tersambung, tapi server tidak mendukung daftar model — ketik nama model manual.", "ok");
      else setAiStatus(`Tersambung. ${models.length} model tersedia.`, "ok");
    }catch(e){ setAiStatus(String(e.message || e), "fail"); }
    finally{ $("#ai-test").disabled = false; }
  };
  $("#ai-save").onclick = async () => {
    const base = $("#ai-base-url").value.trim();
    const key = $("#ai-api-key").value;
    const model = $("#ai-model-manual").value.trim() || $("#ai-model").value;
    if (!base){ setAiStatus("Base URL wajib diisi.", "fail"); $("#ai-base-url").focus(); return; }
    if (!model){ setAiStatus("Nama model wajib diisi. Uji koneksi atau ketik manual.", "fail"); $("#ai-model-manual").focus(); return; }
    state.provider = {base_url: base, model, api_key: key, max_rpm: p.max_rpm || 0,
      instruction: ($("#ai-instruction")?.value || "").trim()};
    try{
      const note = await saveProviderCfg();
      setStatus(note ? "info" : "success", note ? "AI provider tersimpan. " + note : "AI provider tersimpan.");
    }catch(e){ setAiStatus(String(e.message || e), "fail"); return; }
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
  setStatus("info", `${dirty} kalimat siap disimpan. Klik Simpan untuk menerapkan.`);
}
function rejectAiRow(tab, uid){
  const row = tab.rows.find((r) => r.uid === uid);
  if (!row) return;
  row.aiDraft = null; row.aiViolations = []; row.aiApproved = false;
  saveAiDrafts(tab);
  render();
}
function showProviderNeeded(){
  showOverlay(`<div class="card modal-confirm" role="dialog" aria-modal="true" aria-labelledby="ov-title" aria-describedby="ov-desc">
    <div class="card-head">
      <div class="titles"><h2 id="ov-title">Atur Provider AI dulu</h2></div>
      <button class="x-close" type="button" data-close aria-label="Tutup" title="Tutup (Esc)"><i class="fi fi-sr-cross" aria-hidden="true"></i></button>
    </div>
    <div class="card-body">
      <p id="ov-desc" class="confirm-copy">Terjemahkan AI butuh Base URL dan model. Buka menu Provider AI untuk mengisi API key, menguji koneksi, dan memilih model. Setelah tersimpan, klik Terjemahkan AI lagi.</p>
    </div>
    <div class="card-foot">
      <button type="button" data-close data-autofocus>Batal</button>
      <span class="grow"></span>
      <button id="ov-provider-go" class="primary" type="button">Buka Provider AI</button>
    </div></div>`);
  $("#ov-provider-go").onclick = () => { hideOverlay(); showSettings(); };
}
function translateProgressHtml(tr){
  const running = tr.phase === "running";
  const done = tr.done, total = tr.total;
  return `<div class="card narrow modal-translate" role="dialog" aria-modal="true" aria-labelledby="tr-title">
    <div class="card-head"><div class="titles">
      <h2 id="tr-title">${running ? "Menerjemahkan draft..." : tr.title}</h2>
      <p class="sub" id="tr-sub">${esc(tr.sub)}</p>
    </div></div>
    <div class="card-body">
      <div class="tr-progress-row"><span>Progres</span><span id="tr-progress" class="num">${fmt(done)} / ${fmt(total)}</span></div>
      <div class="tbar"><div id="tr-fill" style="width:${total ? (100 * done / total) : 0}%"></div></div>
      ${tr.lastNote ? `<div id="tr-note" class="ai-status ${tr.phase === "failed" ? "fail" : tr.phase === "done" ? "ok" : "idle"}" role="status" aria-live="polite">${esc(tr.lastNote)}</div>` : `<div id="tr-note" class="ai-status idle" role="status" aria-live="polite">Mengirim permintaan ke provider... Draft belum disimpan ke PO; tinjau per kalimat setelah selesai.</div>`}
      ${tr.instruction ? `<div class="tr-instruction">Instruksi: ${esc(tr.instruction)}</div>` : ""}
    </div>
    <div class="card-foot">
      ${running
        ? `<span class="grow" id="tr-foot">${tr.stop ? "Menghentikan proses..." : "Boleh ditutup; progres tetap tampil di status bar."}</span>
           <button id="tr-stop" type="button" class="danger" ${tr.stop ? "disabled" : ""}>${tr.stop ? "Menghentikan..." : "Hentikan"}</button>`
        : `<span class="grow"></span>
           <button id="tr-close" class="primary" type="button" data-close data-autofocus>Tutup</button>`}
    </div></div>`;
}
function wireTranslateOverlay(tr){
  const stopBtn = $("#tr-stop");
  if (!stopBtn || !tr.cancelKey) return;
  stopBtn.onclick = async () => {
    if (!state.translate) return;
    state.translate.stop = true;
    stopBtn.disabled = true;
    stopBtn.textContent = "Menghentikan...";
    renderLiveTranslate();
    const foot = $("#tr-foot"); if (foot) foot.textContent = "Menghentikan proses...";
    try{ await invoke("cancel_engine", {cancelKey: tr.cancelKey}); }catch(_){}
  };
}
function showTranslateProgressOverlay(){
  const tr = state.translate || state.translateLast;
  if (!tr) return;
  if (tr.phase !== "running"){
    showAiTranslateSummary(tr.title, tr.sub, tr.done, tr.total, tr.note, tr.failed, tr.stopped, tr.warnCount, tr.instruction);
    return;
  }
  showOverlay(translateProgressHtml(tr));
  wireTranslateOverlay(tr);
}
function showAiTranslateSummary(title, sub, done, total, note, failed, stopped, warnCount, instruction){
  showOverlay(`<div class="card narrow modal-translate" role="dialog" aria-modal="true" aria-labelledby="tr-title">
    <div class="card-head"><div class="titles">
      <h2 id="tr-title">${title}</h2>
      <p class="sub" id="tr-sub">${esc(sub)}</p>
    </div></div>
    <div class="card-body">
      <div class="tr-progress-row"><span>Progres</span><span id="tr-progress" class="num">${fmt(done)} / ${fmt(total)}</span></div>
      <div class="tbar"><div id="tr-fill" style="width:${total ? (100 * done / total) : 0}%"></div></div>
      <div id="tr-note" class="ai-status ${failed ? "fail" : stopped ? "idle" : "ok"}">${esc(note)}</div>
      ${instruction ? `<div class="tr-instruction">Instruksi: ${esc(instruction)}</div>` : ""}
    </div>
    <div class="card-foot">
      <span class="grow"></span>
      <button id="tr-close" class="primary" type="button" data-close data-autofocus>Tutup</button>
    </div></div>`);
}
function startAiTranslate(tab){
  if (!tab) return;
  const p = state.provider;
  if (!p.base_url || !p.model){ showProviderNeeded(); return; }
  if (state.busy) return;
  const targets = translateTargets(tab);
  if (!targets.length){ setStatus("info", "Tidak ada baris menunggu di tampilan ini. Kosongkan filter atau cek draft yang sudah ada."); return; }
  if (!tab.po || !tab.hash){ setStatus("failed", "Hanya baca: tidak ada hash snapshot PO."); return; }
  const total = targets.length;
  const catLabel = tab.category && tab.category !== "Semua" ? tab.category : "semua kategori";
  const sub = `${fmt(total)} baris · ${catLabel} · model ${p.model}`;
  const instruction = (p.instruction || "").trim();
  const cancelKey = "translate-" + guid();
  let done = 0, warnCount = 0;
  state.translate = {stop:false, done:0, total, warnCount:0, startedAt:Date.now(), title:"Menerjemahkan draft...",
    sub, phase:"running", lastNote:"", cancelKey, instruction};
  const tr = state.translate;
  showTranslateProgressOverlay();
  renderLiveTranslate();
  const drawProgress = () => {
    tr.done = done;
    tr.warnCount = warnCount;
    const pr = $("#tr-progress"), fill = $("#tr-fill"), note = $("#tr-note");
    if (pr) pr.textContent = `${fmt(done)} / ${fmt(total)}`;
    if (fill) fill.style.width = total ? (100 * done / total) + "%" : "0";
    if (note) note.textContent = warnCount
      ? `${warnCount} draft punya token bermasalah (token?). Draft belum disimpan ke PO; tinjau per kalimat setelah selesai.`
      : "Draft belum disimpan ke PO; tinjau per kalimat setelah selesai.";
    renderLiveTranslate();
  };
  state.busy = true; render();
  (async () => {
    let stopped = false, failed = false, failMsg = "";
    try{
      const workDir = joinPath(state.root, "work");
      await invoke("make_dir", {path: workDir}).catch(() => {});
      const uids = targets.map((r) => r.uid);
      for (let i = 0; i < uids.length; i += 10){
        if (tr.stop){ stopped = true; break; }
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
          if (instruction) args.push("--instruction", instruction);
          const res = await runEngine(args, dirOf(tab.po), 900, p.api_key, cancelKey);
          try{ out = JSON.parse(res.stdout); }catch(_){ out = null; }
          if (!out){
            if (tr.stop){
              // Engine was killed by Stop: treat as stopped, not an error.
              stopped = true;
            } else {
              failed = true; failMsg = (res.stderr || res.stdout || "ai-translate gagal").slice(0, 300);
              setStatus("failed", failMsg);
            }
          }
        }catch(e){
          if (tr.stop){ stopped = true; }
          else { failed = true; failMsg = String(e.message || e); setStatus("failed", failMsg); }
        }
        finally{ await invoke("remove_file", {path: reqPath}).catch(() => {}); }
        if (failed) break;
        if (out){
          // Provider membatasi request/menit: pelajari batasnya dan pakai untuk chunk berikutnya.
          if (out.max_rpm > 0 && out.max_rpm !== p.max_rpm){
            p.max_rpm = out.max_rpm;
            await saveProviderCfg().catch(() => {});
          }
          const partialError = out.state !== "ready" ? ((out.errors || [])[0] || out.error || "ai-translate gagal") : null;
          if (partialError){ failed = true; failMsg = partialError; }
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
          tr.done = done;
          tr.warnCount = warnCount;
          drawProgress();
          await saveAiDrafts(tab);
          if (stopped || tr.stop){ stopped = true; break; }
          if (partialError){ setStatus("failed", partialError); break; }
        } else if (stopped){
          await saveAiDrafts(tab);
          break;
        }
      }
    }catch(e){ failed = true; failMsg = String(e.message || e); setStatus("failed", failMsg); }
    finally{
      tr.phase = failed ? "failed" : stopped ? "stopped" : "done";
      tr.stopped = !!stopped || !!tr.stop;
      tr.failed = failed;
      tr.stop = false;
      const kind = failed ? "failed" : stopped ? "stopped" : "done";
      const title = failed ? "Terjemahan gagal" : stopped ? "Terjemahan dihentikan" : "Terjemahan selesai";
      tr.title = title;
      let note, statusMsg;
      if (failed){
        note = `${failMsg ? failMsg + " " : ""}${done ? `${done} draft yang sudah masuk tetap tersimpan. ` : ""}Periksa pengaturan provider lalu coba lagi.`;
        statusMsg = failMsg || "Terjemahan gagal.";
      } else if (stopped){
        note = `Dihentikan di ${done} dari ${total} baris. Draft yang sudah masuk tetap tersimpan. Klik Tutup, lalu tinjau tiap baris: centang Setujui kalimat ini, kemudian klik Simpan.`;
        statusMsg = `Dihentikan. ${done} draft siap ditinjau (${warnCount} token perlu dicek). Belum disimpan — centang yang setuju lalu klik Simpan.`;
      } else {
        note = `${done} draft siap ditinjau (${warnCount} token perlu dicek). Belum disimpan ke PO: klik Tutup, tinjau tiap baris, centang Setujui kalimat ini, lalu klik Simpan.`;
        statusMsg = `Terjemahan AI: ${done} draft siap ditinjau (${warnCount} token perlu dicek). Belum disimpan — centang yang setuju lalu klik Simpan.`;
      }
      tr.lastNote = note;
      tr.note = note;
      tr.warnCount = warnCount;
      tr.sub = sub;
      tr.instruction = instruction;
      state.translate = null;
      state.translateLast = tr;
      state.busy = false;
      render();
      setStatus(failed ? "failed" : stopped ? "info" : "success", statusMsg);
      const ov = $("#overlay");
      if (ov && !ov.classList.contains("hidden") && ov.querySelector(".modal-translate")){
        showAiTranslateSummary(title, sub, done, total, note, failed, stopped, warnCount, instruction);
      }
      renderLiveTranslate();
    }
  })();
}

/* ---------- palette / shortcuts / chrome ---------- */
const COMMANDS = [
  {group:"Proyek", label:"Buat proyek baru", icon:"plus", key:"Ctrl+E", run:() => { state.active = -1; render(); $("#src")?.focus(); }},
  {group:"Proyek", label:"Buka view.json", icon:"folder", key:"Ctrl+O", run:resumeExisting},
  {group:"Proyek", label:"Cari file di folder game (pindai)", icon:"search", key:"", run:scanGame},
  {group:"Proyek", label:"Ekspor file game", icon:"export", key:"", run:() => { const t = state.tabs[state.active]; if (t) exportGameFiles(t); }},
  {group:"Terjemahan", label:"Simpan perubahan", icon:"save", key:"Ctrl+S", run:() => { const t = state.tabs[state.active]; if (t) saveTab(t, false); }},
  {group:"Terjemahan", label:"Coba simpan ulang", icon:"retry", key:"", run:() => { const t = state.tabs[state.active]; if (t?.pending) saveTab(t, false); }},
  {group:"Terjemahan", label:"Terjemahkan dengan AI", icon:"spark", key:"", run:() => { const t = state.tabs[state.active]; if (!t) return; if (!state.provider.base_url || !state.provider.model) showProviderNeeded(); else startAiTranslate(t); }},
  {group:"Terjemahan", label:"Cari teks atau uid", icon:"search", key:"Ctrl+F", run:() => { $("#search").focus(); $("#search").select(); }},
  {group:"Tampilan", label:"Provider AI", icon:"gear", key:"", run:showSettings},
  {group:"Tampilan", label:"Ganti tema terang/gelap", icon:"theme", key:"", run:toggleTheme},
];
const CMD_ICON = {
  plus:"fi-sr-plus",
  folder:"fi-sr-folder",
  search:"fi-sr-search",
  export:"fi-sr-upload",
  save:"fi-sr-disk",
  retry:"fi-sr-rotate-right",
  spark:"fi-sr-sparkles",
  gear:"fi-sr-settings",
  theme:"fi-sr-moon",
};
function toggleTheme(){
  state.theme = state.theme === "dark" ? "light" : "dark";
  document.documentElement.dataset.theme = state.theme;
  localStorage.setItem("gt-theme", state.theme);
  const b = $("#btn-theme"); if (b) b.title = state.theme === "dark" ? "Ganti ke tema terang" : "Ganti ke tema gelap";
}
function showPalette(){
  let sel = 0, query = "";
  const list = () => {
    const q = query.trim().toLowerCase();
    return COMMANDS.map((c, i) => ({...c, i}))
      .filter((c) => !q || c.label.toLowerCase().includes(q) || c.group.toLowerCase().includes(q));
  };
  const draw = () => {
    const items = list();
    if (sel >= items.length) sel = Math.max(0, items.length - 1);
    let html = "", lastGroup = "";
    items.forEach((c, n) => {
      if (c.group !== lastGroup){ lastGroup = c.group; html += `<div class="pal-group">${esc(c.group)}</div>`; }
      html += `<button type="button" class="palette-item ${n === sel ? "sel" : ""}" data-n="${n}" role="option" aria-selected="${n === sel}">
        <i class="fi ${CMD_ICON[c.icon] || "fi-sr-plus"}" aria-hidden="true"></i>
        <span class="pal-label">${esc(c.label)}</span>
        ${c.key ? `<kbd>${esc(c.key)}</kbd>` : ""}</button>`;
    });
    $("#pal-list").innerHTML = html || `<div class="pal-empty">Tidak ada perintah yang cocok dengan "${esc(query)}".</div>`;
    const cur = $("#pal-list .palette-item.sel");
    if (cur) cur.scrollIntoView({block:"nearest"});
  };
  const run = (n) => { const items = list(); const c = items[n]; if (!c) return; hideOverlay(); c.run(); };
  showOverlay(`<div class="card narrow modal-palette" role="dialog" aria-modal="true" aria-labelledby="ov-title">
    <div class="pal-search">
      <i class="fi fi-sr-search" aria-hidden="true"></i>
      <input id="pal-input" type="text" placeholder="Ketik perintah..." aria-label="Cari perintah" autocomplete="off" spellcheck="false" data-autofocus>
      <kbd>Esc</kbd>
    </div>
    <div class="pal-list" id="pal-list" role="listbox" aria-label="Daftar perintah"></div>
    <div class="pal-foot"><span><kbd>↑</kbd><kbd>↓</kbd> pilih</span><span><kbd>Enter</kbd> jalankan</span><span><kbd>Esc</kbd> tutup</span></div>
  </div>`);
  const input = $("#pal-input");
  draw();
  input.focus();
  input.oninput = () => { query = input.value; sel = 0; draw(); };
  input.onkeydown = (e) => {
    const items = list();
    if (e.key === "ArrowDown"){ sel = items.length ? (sel + 1) % items.length : 0; draw(); e.preventDefault(); }
    else if (e.key === "ArrowUp"){ sel = items.length ? (sel - 1 + items.length) % items.length : 0; draw(); e.preventDefault(); }
    else if (e.key === "Enter"){ run(sel); e.preventDefault(); }
    else if (e.key === "Escape"){ hideOverlay(); e.preventDefault(); }
    e.stopPropagation();
  };
  $("#pal-list").onclick = (e) => {
    const b = e.target.closest(".palette-item"); if (b) run(Number(b.dataset.n));
  };
}
async function closeTab(i){
  const tab = state.tabs[i];
  if (!tab) return;
  if (state.busy){ setStatus("failed", "Tunggu operasi yang sedang berjalan selesai."); return; }
  if (dirtyRows(tab).length || tab.pending || tab.pendingInvalid){
    if (!await confirmOverlay("Tutup tanpa menyimpan?",
        "Perubahan yang belum disimpan di memori akan hilang. Batch yang sudah tertulis tetap ada di disk.", "Tutup tanpa menyimpan")) return;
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
const paletteBtn = $("#btn-palette");
if (paletteBtn) paletteBtn.onclick = showPalette;
$("#btn-theme").onclick = toggleTheme;
$("#btn-save").onclick = () => { const t = state.tabs[state.active]; if (t) saveTab(t, false); };
$("#btn-retry").onclick = () => { const t = state.tabs[state.active]; if (t) saveTab(t, false); };
$("#btn-export").onclick = () => { const t = state.tabs[state.active]; if (t) exportGameFiles(t); };
$("#btn-translate").onclick = () => { const t = state.tabs[state.active]; if (!t) return; if (!state.provider.base_url || !state.provider.model) showProviderNeeded(); else startAiTranslate(t); };
$("#btn-settings").onclick = showSettings;
if ($("#translate-status")) $("#translate-status").onclick = showTranslateProgressOverlay;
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
  const idx = LOCALES.findIndex(([c]) => c === state.locale);
  preset.selectedIndex = idx;
  code.value = state.locale;
  localStorage.setItem("gt-locale", state.locale);
  if (inTauri && state.root) writeAtomic(joinPath(state.root, "target-locale.txt"), state.locale).catch(() => {});
  $("#locale-hint").textContent = !validLocale(state.locale) ? "Kode locale tidak valid."
    : idx < 0 ? "Kode kustom dipakai untuk proyek baru." : "Dipakai untuk proyek baru.";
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
  tab.status = {kind:"info", text:"Data demo (browser). Aksi engine butuh aplikasi Tauri."};
  applyFilter(tab);
  state.tabs.push(tab); state.active = 0;
}

/* ---------- smooth scroll (wheel, ala Lenis, tanpa dependency) ---------- */
function initSmoothScroll(){
  const STATE = new WeakMap();
  const findScroller = (node) => {
    if (node && node.nodeType !== 1) node = node.parentElement;
    for (let el = node; el && el !== document.documentElement; el = el.parentElement){
      if (el.scrollHeight <= el.clientHeight + 1) continue;
      const oy = getComputedStyle(el).overflowY;
      if (oy === "auto" || oy === "scroll") return el;
    }
    return document.scrollingElement;
  };
  const st = (el) => {
    let s = STATE.get(el);
    if (!s){
      s = {cur: el.scrollTop, target: el.scrollTop, raf: 0};
      el.addEventListener("scroll", () => {
        // Sinkron saat scroll dari program/kode lain (scrollIntoView, q.scrollTop = ...), bukan dari animasi kita.
        if (!s.raf && Math.abs(el.scrollTop - s.cur) > 2){ s.cur = el.scrollTop; s.target = el.scrollTop; }
      }, {passive:true});
      STATE.set(el, s);
    }
    return s;
  };
  const maxOf = (el) => Math.max(0, el.scrollHeight - el.clientHeight);
  const tick = (el, s) => {
    s.cur += (s.target - s.cur) * 0.22;
    if (Math.abs(s.target - s.cur) < 0.5){ s.cur = s.target; s.raf = 0; el.scrollTop = s.cur; return; }
    el.scrollTop = s.cur;
    s.raf = requestAnimationFrame(() => tick(el, s));
  };
  const reduced = window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  document.addEventListener("wheel", (e) => {
    if (e.ctrlKey || reduced || Math.abs(e.deltaY) < 1) return;
    const t = e.target;
    if (t && t.closest && t.closest("textarea:not(#agent-prompt), input, select")) return;
    const el = findScroller(t);
    if (!el) return;
    const s = st(el);
    if (!s.raf && Math.abs(el.scrollTop - s.cur) > 2){ s.cur = el.scrollTop; s.target = el.scrollTop; }
    const delta = e.deltaMode === 1 ? e.deltaY * 16 : e.deltaY;
    const base = s.raf ? s.target : el.scrollTop;
    const max = maxOf(el);
    // Tidak bisa scroll ke arah itu: biarkan native (overscroll ke parent tetap normal).
    if ((base <= 0 && delta < 0) || (base >= max - 0.5 && delta > 0)) return;
    e.preventDefault();
    if (!s.raf) s.cur = el.scrollTop;
    s.target = Math.max(0, Math.min(max, base + delta));
    if (!s.raf) s.raf = requestAnimationFrame(() => tick(el, s));
  }, {passive:false});
}

/* ---------- boot ---------- */
(async () => {
  initSmoothScroll();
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
    if (!engine) setStatus("failed", "Engine gtrans tidak ditemukan. Taruh gtrans di PATH atau set GTRANS_ENGINE.");
  }catch(e){ setStatus("failed", String(e.message || e)); }
})();
