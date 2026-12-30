# Problem: Save gagal di Windows, `os error 161`

Laporan buat AI/agent berikutnya yang memeriksa bug ini di desktop Sul.
Baca `AGENTS.md` di root repo dulu. Panggil user **Sul**.

**Status: selesai (2026-12-30).** Di build `v0.1.0 (7fd0f8a)`, Save di
project DST Sul lolos di Windows: banner pending hilang dan Done naik
ke 13. Ada tiga root cause, dan semuanya sudah diperbaiki:
`/D:/...` (`00e1290`), verbatim `//?/D:/...` (`5edb221`), dan bentuk
tiga-slash dari engine lama (`7fd0f8a`). Masalah turunan di sidecar
lama dicatat di `docs/problem-import-lua-dst.md`.

## Gejala

- App: GT Review (Tauri), portable Windows, build dari GitHub Actions
  workflow `windows-portable`, repo private `zhapers/game-translate-tool-rust`.
- Project nyata pertama: Don't Starve Together, `strings.pot` disalin dari
  `data/databundles/scripts.zip` → `scripts/languages/strings.pot`.
  Project kebuka normal: **90.083 unit**, antrean dan editor jalan.
- Sul menerjemahkan beberapa baris, klik Save → gagal:
  status bar `Failed  The specified path is invalid. (os error 161)`,
  banner `N pending edit(s) not yet applied to the PO.`,
  translation terkunci (LOCKED), tombol Retry save / Reload latest PO.
- Pertama 10 unsaved edits, sesudah build perbaikan dilaporkan masih sama
  dengan **19 unsaved edits**. Edit hanya hidup di memori GUI karena Save
  gagal sebelum journal tertulis; tutup app = edit hilang.
- Path user mengandung spasi:
  source `D:\Mod Area\Modding Subtitle\dont-starve-together`,
  workspace folder terpisah di area yang sama (nama persis belum tercatat).
  Tab project tampil `po_native/view.json · id`.

## Root cause pertama (sudah diperbaiki)

Engine menulis path Windows ke `view.json` sebagai `/D:/Mod Area/...`
(garis miring di depan huruf drive). `/D:/...` pathname invalid di Windows
→ `os error 161`. Spasi di path bukan penyebab; argumen spawn engine sudah
array, aman.

Fix yang sudah ter-push:

- `00e1290` — `` `py_path_str`: jangan kasih `/` di depan `D:` biar path Windows ga invalid ``
  (`rust/app/src/core/po.rs`: prefix drive/UNC dinormalisasi, tidak ditambah
  `/`; test regresi `#[cfg(windows)]`).
- `cb61212` — `app.js`: `parseView` merapikan path lama `/D:/...` jadi
  `D:/...` supaya project yang sudah terlanjur dibuat tetap bisa dibuka,
  plus `createProject` menolak workspace sama/overlap source dengan pesan
  jelas (sebelumnya error `import.json ... os error 2`).

CI run #4 untuk `cb61212` hijau (11m10s), artifact
`GT-Review-windows-portable` 4.818.025 bytes:
https://github.com/zhapers/game-translate-tool-rust/actions/runs/52718468636/artifacts/18227292876

## Terkonfirmasi (screenshot build `2956c29`)

Build terbaru jalan — status bar `v0.1.0 (2956c29)` — dan Save masih
gagal dengan path penuh di status bar:

```text
//?/D:/Mod Area/Modding Subtitle/dont-starve-together-work/projects/po_native/edits: The specified path is invalid. (os error 161)
```

Jadi bukan exe lama. Root cause kedua, masih keluarga yang sama:

- `resolve()` engine (`pycompat.rs`) memakai `std::fs::canonicalize`,
  yang di Windows mengembalikan path verbatim `\\?\D:\...`.
- `py_path_str` (`po.rs`) menormalkan separator prefix itu menjadi
  `//?/D:`, lalu `build_view` menyimpannya ke `view.json` (`doc.po`).
- GUI lama hanya merapikan `/D:/...`, bukan `//?/D:/...`;
  `joinPath` mempertahankannya, `write_text_atomic` menerimanya
  sebagai path extended-length — bentuk `//?/` tidak valid
  (extended path Windows harus persis `\\?\`), maka `161`.
- Gagalnya di langkah pertama `saveTab`: `create_dir_all` folder
  `edits` untuk journal `gui-pending.json`, jadi journal tidak
  pernah tertulis dan edit hanya hidup di memori.

Fix:

- `po.rs`: `py_path_str` membuang penanda verbatim (`//?/` →
  `D:`, `//?/UNC/` → `//`) + test regresi verbatim drive/UNC.
- `app.js`: `parseView` menormalkan `doc.po` verbatim lama
  (`//?/D:/...`, `\\?\D:\...`, `//?/UNC/...`, `\\?\UNC\...`)
  ke path biasa, jadi workspace yang sudah terlanjur dibuat
  tetap bisa save tanpa re-import.

## Masih gagal di build `5edb221` (screenshot kedua)

Build `5edb221` jalan (label `v0.1.0 (5edb221)`), Save tetap gagal
dengan path yang sama persis. Berarti `doc.po` workspace Sul bukan
bentuk `//?/D:/...` yang sudah ditangani, melainkan bentuk dari
engine sebelum `00e1290`:

- import DST dibuat sebelum `00e1290`, saat `py_path_str` lama
  menambahkan `/` di depan hasil `join` yang sudah ber-prefiks
  verbatim: `"/" + "//?/D:/..."` = `"///" + "?/D:/..."`.
- `parseView` build `5edb221` tidak mengenali bentuk tiga-slash
  itu, lalu `joinPath` meruntuhkannya jadi `/?/D:/...` — invalid
  (komponen `D:` di tengah path), tetap `os error 161`.
- Terverifikasi dengan simulasi JS persis dari `app.js`:
  `///"+"?/D:/...` lolos utuh, `editsDir` jadi `/?/D:/.../edits`.

Fix lanjutan: `parseView` menormalkan semua bentuk awalan verbatim
(banyak slash + `?` + slash, termasuk varian `UNC`) dan slash di
depan drive; `py_path_str` membuang penanda verbatim tanpa peduli
jumlah slash di depannya.

## Yang belum terkonfirmasi

Sul melaporkan error yang sama sesudah run #4. Belum bisa dipastikan dari
screenshot apakah:

1. yang dijalankan masih exe lama (artifact run #2 / folder lama), atau
2. fix belum kena dan masih ada bentuk path invalid lain di jalur Save.

Saat laporan itu dibuat, error tidak menyebut path yang gagal dan app tidak
menampilkan versi/build, jadi screenshot tidak cukup buat membedakan.
Batch sesudah dokumen ini menambahkan dua hal diagnostik:

- semua error file di shell Tauri menyebut path targetnya
  (`rust/gui/src-tauri/src/main.rs`, `write_text_atomic` dkk.), dan
- label versi + hash commit kecil di status bar kanan bawah
  (format `v0.1.0 (abcdefg)`), dari `CARGO_PKG_VERSION` + `GIT_HASH`
  yang di-emit `build.rs` (`GITHUB_SHA` di CI, git lokal, fallback `dev`).

## Dugaan tersisa / yang harus dicek

1. **Exe lama.** Cek label versi di status bar: hash-nya harus commit
   terbaru di `main`, bukan `d374d60` (run #2) / `cb61212` (run #4).
   Pastikan zip diekstrak ke folder baru dan exe dari folder itu yang jalan.
2. **Path gagal persisnya.** Dengan error baru, status bar akan berbunyi
   `<path>: The specified path is invalid. (os error 161)`. Path itu
   menunjukkan tahap mana yang gagal:
   - `.../edits/gui-pending.json` atau folder `edits` → konstruksi path
     GUI dari `doc.po`.
   - path `.tmp-<pid>` → `write_text_atomic` di shell.
   - pesan dari engine (`apply-edits`) → sisi engine, bukan GUI.
3. **Bentuk `doc.po` di `view.json` workspace Sul.** Buka file-nya, cek
   field `po`: masih `/D:/...` (project lama, harus dirapikan `parseView`),
   `D:/...` (benar), `D:\...` (harus tetap jalan), relatif (digabung
   `dirOf(viewPath)`), atau UNC `//server/share/...`.
   Audit terakhir menemukan `joinPath` di `ui/app.js` meruntuhkan `//`
   jadi `/`, yang merusak UNC; sudah diperbaiki di batch yang sama
   (leading `//` dipertahankan). Path Sul lokal `D:`, jadi ini bukan
   penyebab kasusnya, tapi jangan regresi.
4. **Drive-relative `D:foo`** (tanpa slash sesudah colon): `isAbs` menganggap
   relatif, lalu `joinPath(dir, "D:foo")` menghasilkan colon di tengah path
   → 161. `py_path_str` sesudah fix tidak menghasilkan bentuk ini untuk
   path absolut, tapi cek `view.json` lama / project hasil import lain.
5. **Karakter invalid lain** di nama folder workspace (mis. hasil rename),
   atau path terlalu panjang. Error berpath akan memperlihatkannya.

## File / fungsi relevan

- `rust/gui/ui/app.js`
  - `joinPath`, `dirOf`, `isAbs` (atas file): konstruksi path string.
  - `parseView(text, viewPath)`: baca `doc.po`, rapikan `/D:/...`,
    gabung path relatif terhadap folder `view.json`.
  - `saveTab(tab, advance)`: journal `edits/gui-pending.json` →
    delta `<batch>.json` → engine `apply-edits --view` → verifikasi →
    hapus journal. Gagal di langkah pertama = journal tidak pernah ada.
- `rust/gui/src-tauri/src/main.rs`
  - `write_text_atomic`: `create_dir_all(parent)` → tmp
    `with_extension("tmp-<pid>")` → fsync → rename. Di sinilah 161 pertama
    muncul, dulu tanpa path di pesan error.
  - `read_text`, `list_dir`, `remove_file`, `move_path`, `make_dir`:
    error sudah berpath.
- `rust/app/src/core/po.rs`
  - `py_path_str`: menulis path ke `view.json`/PO. Fix `00e1290` di sini.

## Reproduksi di Windows

1. Download artifact `windows-portable` terbaru dari Actions, ekstrak ke
   folder baru, jalankan `GT-Review.exe`. Catat label versi di status bar.
2. Salin `strings.pot` DST (atau file `.po`/`.pot` kecil apa pun) ke folder
   ber-spasi, mis. `D:\Mod Area\tes\source`, buat workspace kosong terpisah
   `D:\Mod Area\tes\work`.
3. Create project dari source itu, workspace folder kosong tadi.
4. Terjemahkan 1 baris, Save.
   - Lolos: banner pending hilang, Done naik, `edits/` + PO ter-update.
   - Gagal: screenshot status bar penuh (path + error + label versi).

Jangan klik Reload latest PO saat ada pending edits; itu jalur pemulihan
yang bisa membuang edit. Jangan hapus folder workspace.

## Aturan main

- Commit gaya geet-commit-style: Indonesia santai, backtick teknis, tanpa
  prefix `feat:`/`fix:`, atomic kecil, verifikasi, push sekali di akhir.
- Skill wajib: ponytail (perubahan terkecil lengkap), caveman (laporan
  ringkas), Taste + Impeccable hanya kalau menyentuh desain visual.
- GUI tidak pernah menulis PO/`view.json`; delta + journal saja, engine
  yang menerapkan. Output engine byte-for-byte, `--json` aditif.
- Build Windows di GitHub Actions, bukan di laptop Sul.
