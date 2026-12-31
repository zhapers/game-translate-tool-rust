# Problem: import `strings.lua` gagal, terjemahan DST tidak tampil di game

Laporan buat AI/agent berikutnya. Baca `AGENTS.md` di root repo dulu.
Panggil user **Sul**.

Status: **selesai untuk jalur dasar** (2026-12-31). Adapter Lua (`ba29c08`)
berhasil membaca `strings.lua`, dan terjemahan tampil di game DST
(screenshot menu "Buat dunia pertamamu?", "Sendirian", "Bersama").
Baris yang belum diterjemahkan tetap Inggris, sesuai isi PO.
Scan folder DST penuh (`scripts.zip` asli) belum diverifikasi.

## 1. Import `strings.lua` ditolak

Build `v0.1.0 (7fd0f8a)`. Sul import folder
`D:\Mod Area\Modding Subtitle\dont-starve-together` yang berisi
`strings.lua` dari `scripts.zip` DST. Hasil:

```text
state: failed
projects: 0
skipped: strings.lua — unknown ordinary non-text/unsupported text format
error: \\?\D:\Mod Area\Modding Subtitle\dont-starve-together — no translatable text files
```

Penyebab: engine belum punya adapter untuk file Lua, jadi `strings.lua`
dilewati saat scan dan tidak ada teks yang terambil.

Catatan kecil: path di pesan error masih tampil dengan penanda verbatim
`\\?\`. Ini hanya tampilan dan tidak memengaruhi hasil.

## 2. Ekspor `strings.pot` tidak mengubah teks di game

Ekspor dari project `strings.pot` berhasil:
`Exported to D:\Mod Area\Modding Subtitle\dont-starve-together-hasil. 1 file(s)`.
Terjemahan seperti `Pilih cara bermainmu` sudah ada di file hasil.

Sul lalu menimpa `scripts/languages/strings.pot` di dalam `scripts.zip`
dengan file hasil. Teks di menu Host Game tetap Inggris.

Penyebab, terverifikasi dari isi `scripts.zip`:

- Teks Inggris diambil dari `scripts/strings.lua`, contohnya baris
  `PLAYSTYLE_TITLE = "Pick your server's playstyle."`.
- Terjemahan dimuat lewat `LanguageTranslator:LoadPOFile(LOC_ROOT_DIR ..
  locale.strings, locale.code)` di `scripts/languages/loc.lua` dan
  `language.lua`. File yang dimuat hanya file `.po` bahasa resmi
  (`chinese_s.po`, `german.po`, `french.po`, dan seterusnya).
- `strings.pot` hanya template untuk penerjemah dan tidak pernah dimuat
  game.
- Di Steam, hanya `chinese_s.po` dan `chinese_t.po` yang bertanda
  `in_steam_menu = true`.

## 3. Mengubah `scripts.zip` memicu "Game Files Hash Mismatch"

DST mengecek hash file di `data\databundles\` (ada `hashes.txt`). Begitu
isi `scripts.zip` berubah, game menampilkan layar **Game Files Hash
Mismatch**. Pemulihan: Steam → Properties → Installed Files → **Verify
integrity of game files**.

Mengganti file resmi game bukan jalur rilis. Sul memutuskan tidak membuat
mod bahasa. Untuk tes cepat, jalurnya adalah menimpa satu file `.po` resmi
(mis. `chinese_s.po`), memilih bahasa itu di Steam, lalu menekan **Play
Anyway**. Kembalikan file asli sesudah tes.

## 4. Sidecar project lama: `source_root` rusak

Project DST dibuat dengan engine sebelum `00e1290`. Sidecar
`projects\po_native\project.meta.json` menyimpan:

```text
"source_root": "/\\\\?\\D:/Mod Area/Modding Subtitle/dont-starve-together-work/staged"
```

Akibatnya ekspor gagal dengan `file sumber tidak ada:
\\?\D:\...\po_native\Mod Area\...\staged\files\...\strings.pot`, karena
path itu digabung ke folder `po_native`.

Sudah diperbaiki manual di workspace Sul. Backup ada di
`project.meta.json.bak`, dan hanya field `source_root` yang diganti
menjadi `D:/Mod Area/Modding Subtitle/dont-starve-together-work/staged`.

Gap yang tersisa: engine belum memperbaiki sendiri sidecar lama yang
berisi bentuk ini. Project yang di-import dengan build `5edb221` ke atas
tidak kena, karena `py_path_str` sudah membuang penanda verbatim.

## 5. Review adapter Lua (`d8e3356`): scan belum mengenali `strings.lua`

Adapter `lua` sudah ada dan CI Windows hijau (100 test passed). Review
oracle pada salinan `strings.lua` DST: parser dan apply benar,
hasilnya **14.499 unit**, dan semuanya cocok dengan `msgctxt`/`msgid`
di `strings.pot`. Tapi ada temuan yang harus diperbaiki sebelum tes di
GUI:

- **BLOCKER:** `looks_like_lua_table` di `sniff.rs` mensyaratkan `{` di
  baris yang sama dengan `NAME =`. Di DST, `STRINGS =` ada di baris 47
  dan `{` di baris 48, sedangkan `scan` hanya membaca head 4096 byte
  (`DETECT_BYTES`) yang isinya komentar. Akibatnya **Scan game folder**
  menandai `strings.lua` sebagai `unsupported_format`. Import langsung
  kebetulan lolos karena membaca head 64 KB dan punya fallback `.lua`.
- **PENTING:** apply gagal total kalau ada terjemahan yang diawali
  karakter U+E000 sampai U+FFFF (mis. koma fullwidth `，`), karena
  verifikasi memakai filter ikon controller (byte 238/239).
- **PENTING:** setiap file `.lua` menghabiskan budget sampel `scan`
  sebelum isinya dicek, jadi file `.po` bisa jadi `not_checked` di
  folder game dengan banyak skrip.
- **PENTING:** dedup uid di `finalize` O(n²).
- **MINOR:** `.lua` yang bukan tabel bisa terdeteksi sebagai `csv`;
  token tanda baca memakai alokasi heap per token.

Status: sebagian sudah diperbaiki di `5dec298` dan `7abf338` (CI hijau,
102 test passed). Cek ulang oracle: deteksi `STRINGS =\n{`, verifikasi
apply fullwidth, dedup `HashMap`, dan token tanda baca sudah benar, dan
hasil `strings.lua` DST tetap **14.499 unit**.

Temuan sisa dari cek ulang:

- **PENTING:** regex `lua_table_re` di `sniff.rs` mengizinkan indentasi
  sebelum `NAME = {`. Akibatnya baris di dalam fungsi seperti
  `    self.data = {}` ikut cocok, sehingga skrip komponen dan prefab DST
  biasa tetap terdeteksi sebagai `lua` dan memakan budget sampel scan
  (maksimal 2000). `scripts/strings.lua` ada di akhir urutan abjad
  `scripts.zip`, jadi pada scan folder DST penuh budget kemungkinan habis
  sebelum sampai ke file itu. Perbaikan: jangkar regex ke kolom 0.
- **MINOR:** pre-check `.lua` di `scan.rs` berjalan sebelum cek ukuran,
  dan untuk entri BA2 seluruh entri didekompres dua kali.

Status: sudah diperbaiki di `ba29c08`. Regex sekarang dijangkar kolom 0,
jadi skrip komponen/prefab ber-indentasi ditolak tanpa memakan budget.
CI Windows hijau, 102 test passed. Cek ulang oracle pada salinan DST
asli:

- `strings.lua`, `skin_strings.lua`, `strings_pretranslated.lua`
  (CRLF), `strings_stageactor.lua`, dan dua file Balatro terdeteksi
  `lua` dari 4096 byte pertama.
- `classify` untuk `scripts/strings.lua` memberi `include` tanpa
  review, jadi role `supplemental` dan ikut terpilih default di GUI.
- Distribusi 14.499 unit: 14.401 `text`, 41 `blank`, 30 `format`,
  18 `technical`, 9 `camel`, 0 `binary`.

Keputusan oracle: aman dites lewat GUI, dengan catatan. Regex masih
meloloskan skrip yang punya tabel di kolom 0, misalnya `local states =`
atau `return {` di `speech_*.lua` dan `tuning.lua`. Perkiraan hanya
ratusan dari ribuan skrip, jadi budget 2000 kemungkinan cukup, tapi
belum terbukti pada `scripts.zip` asli. Kalau `scripts/strings.lua`
berstatus `not_checked` setelah scan, berarti lebih dari 2000 file `.lua`
lolos dan regex atau urutan scan perlu diperketat.

## 6. Scan folder DST penuh: `scripts.zip` ditolak batas ZIP

Sul menjalankan Scan pada `D:\Mod Area\Modding Subtitle\dont-starve-together`
yang berisi `strings.lua`, atau pada `data\databundles`. Hasil GUI:
0 kandidat. Reproduksi dengan `gtrans.exe` build `ba29c08`:

- Scan folder sumber yang hanya berisi `strings.lua`: 1 kandidat `lua`.
  Adapter bekerja.
- Scan `data\databundles`: `errors` berisi
  `{"rel_path":"scripts.zip","error":"jumlah entri ZIP melewati batas"}`.
  `scripts.zip` punya **4133 entri** dan total dekompresi **275,1 MB**,
  sedangkan `zip_entries` di `scan.rs` membatasi `MAX_ENTRIES = 4096` dan
  `MAX_TOTAL_BYTES = 256 MB`. `stage.rs` (import) memakai `zip_entries`
  yang sama, jadi import `scripts.zip` juga akan gagal.

Hitungan budget kalau batas itu dilonggarkan (port regex + strip komentar
pada semua bundle, `scripts.zip` dibuka): `sampled_units` 1612 dari 2000,
`sampling_bytes` 241,4 MB dari 256 MB. `scripts/strings.lua` tetap
kebagian sampel. Belum termasuk file `.lua` di luar `scripts.zip` yang
lolos regex, jadi marginnya tipis.

Perbaikan: `1527094` menaikkan `MAX_ENTRIES` 4096 ke 16384 dan
`MAX_TOTAL_BYTES` 256 MB ke 512 MB, plus test ZIP 5000/16385 entri.
`bd59b0b` menambah `#[derive(Debug)]` di `ZipEntryMeta` supaya test
`unwrap_err()` bisa compile. CI hijau, 103 test passed.

Hasil scan `data\databundles` dengan `gtrans.exe` build `bd59b0b`:
`errors` 0, `not_checked` 0, `sampled_units` 1580, `containers_opened` 7.
`scripts/strings.lua` ada di `candidates` dengan `adapter_id: "lua"`,
`role: "supplemental"`, `n_entries: 14499`. `scripts/languages/strings.pot`
tetap `po | primary | 90126`.

Catatan: total kandidat 406, kebanyakan skrip `.lua` lain di `scripts.zip`
yang punya tabel di kolom 0 (`map/static_layouts/*`, `misc_items.lua`,
`clothing.lua`, `scrapbookdata.lua`, `speech_*.lua`). GUI memilih semua
`primary` dan `supplemental` secara default, jadi sebelum import Sul perlu
membatalkan centang file yang tidak diinginkan, atau deteksinya diperketat.

## 7. AI Provider + Translate 1 klik dengan review draft (2026-12-31)

Fitur baru di `4059f9a` (CI Windows hijau, 113 test passed, artifact
`GT-Review-windows-portable` 5.808.693 bytes):

- **Engine:** `providers.rs` ganti `OllamaProvider` dengan
  `OpenAiCompatProvider` (ureq 2.12 + rustls, https; `POST
  {base_url}/chat/completions`, `GET {base_url}/models`, header
  `Authorization: Bearer` hanya kalau key ada). API key hanya dari env
  (`--api-key-env`, default `GTRANS_API_KEY`). Command baru `ai-provider`
  dan `ai-translate`; `translate --provider openai` wajib `--base-url` +
  `--model`. Delta `gtrans.edits/1` dapat field opsional `fuzzy: true`
  (lewati validasi token, tandai flag fuzzy di PO).
- **GUI:** tombol **Settings** (Base URL, API Key, Test connection,
  dropdown model + input manual) dan tombol **Translate**. Config
  disimpan di `ai-provider.json` di folder portable; di Windows key
  dienkripsi DPAPI (`secret_protect`/`secret_unprotect`), fallback
  plaintext kalau DPAPI tidak tersedia. `run_engine` menyuntikkan
  `GTRANS_API_KEY` ke proses engine, key tidak masuk argv/log/JSON.
- **Alur Translate 1 klik:** pilih kategori (mis. Menu & UI di DST:
  3.323 unit, 3.291 pending) lalu klik Translate. Engine menerjemahkan
  baris yang terlihat (filtered, target kosong, belum ada draft) per
  chunk 10. Hasil masuk `row.aiDraft` di memori + `work/ai-drafts.json`
  (bukan PO, bukan journal, tidak ada save otomatis). Review per kalimat
  di editor (`#ai-draft`, violation token, `#ai-approve`, `#ai-reject`)
  atau ceklist `.ai-check` di antrean. Kalimat yang disetujui pindah ke
  `row.target`/`dirty` (dengan `fuzzy:true` kalau token rusak), lalu
  tombol Save menerapkannya lewat journal → delta → `apply-edits`.
  Draft yang belum disetujui tetap tampil setelah Save.

Smoke test engine dengan `gtrans.exe` artifact + mock server lokal:
`ai-provider` daftar model OK, key salah → 401, `ai-translate` 2 item OK,
key tidak muncul di stdout/stderr.

Uji provider nyata (2026-12-31): 9Router lokal di
`http://127.0.0.1:20128/v1` (OpenAI-compatible). `ai-provider` dari
artifact `2cb97af` mengembalikan 797 model. `ai-translate` dengan model
`ORC` pada 10 baris Menu & UI DST (`view.json` asli) selesai 5,5 detik,
semua hasil berbahasa Indonesia, placeholder `{hours}`/`{minutes}`/
`{seconds}` utuh, key tidak muncul di stdout/stderr. Uji alur GUI pada
`view.json` DST asli (fungsi asli `app.js`): kategori Menu & UI → 3.323
baris, `translateTargets` 3.291 draft; approve memindahkan draft ke
`target` + `dirty`, token rusak → `fuzzy:true`, reject membuang draft,
`ai-drafts.json` tersimpan. E2E tulis-balik pada salinan workspace:
`ai-translate` → delta `fuzzy` → `apply-edits` → status PO `fuzzy` /
`translated` benar, ekspor `strings.lua` memuat terjemahan; workspace
asli tidak tersentuh.

Uji 30 baris Menu & UI nyata lewat 9Router `ORC` (salinan workspace):
27 hasil dalam 55 detik, 3 baris gagal karena provider HTTP 503 di
tengah chunk (saldo provider upstream habis). Hasil parsial 27 tetap
dikembalikan dan di-apply (`translated: 27`), token placeholder utuh.
Ini menguji jalur gagal-sebagian: GUI menyimpan draft chunk yang sudah
masuk, menampilkan error, dan baris yang belum dapat bisa diulang dengan
klik Translate lagi.

Pacing rate limit (`7dff563`, `c60e2b0`): error 429 `30 requests per
minute` masih muncul setelah fix retry karena engine mengirim request
terus-menerus. Sekarang `rate_limit_rpm` membaca angka N dari body
`N requests per minute`, provider men-set pacing `60/(N-1)` detik per
request (dibagi antar worker), retry rate-limit sampai 6 percobaan, dan
`ai-translate` mengembalikan `"max_rpm"` yang dipelajari. GUI menyimpan
`max_rpm` di `ai-provider.json` dan mengirim `--max-rpm` ke chunk
berikutnya. Uji nyata 9Router `Snifox AI/deepseek/deepseek-v4.1-flash-ultrafast`
40 baris dalam 4 chunk: semua sukses, chunk 2 belajar `max_rpm=30`,
chunk 3 35,8 detik dan chunk 4 19,7 detik. CI hijau 117 test passed.

Error nyata di app Sul (2026-12-31): provider membungkus 429
`rate limit exceeded: 30 requests per minute (reset after 11s)` sebagai
HTTP 503. Engine lama retry 1+2+3 = 6 detik lalu menyerah sebelum reset
11 detik. Fix `572001f`: `retry_after_seconds` membaca `reset after Ns` /
`retry after Ns` / `Retry-After: N` dari body, dan `pause_or_raise`
menunggu `max(retry_delay * attempt, N)` (maksimal 120 detik). CI hijau
115 test passed; smoke test mock 503 `reset after 2s` → retry sukses
2 panggilan, 4,7 detik. Artifact:
`GT-Review-windows-portable` 5.810.606 bytes
(https://github.com/zhapers/game-translate-tool-rust/actions/runs/52883383018/artifacts/18295209103).

## Langkah berikutnya

1. Riset format `strings.lua` dan pilihan parser. File game dianggap
   untrusted dan tidak boleh dieksekusi.
2. Tambah adapter Lua yang byte-preserving, dengan uid yang cocok dengan
   `msgctxt` di `.po` resmi DST (mis.
   `STRINGS.UI.SERVERCREATIONSCREEN.PLAYSTYLE_TITLE`).
3. Tes import `strings.lua`, terjemahkan beberapa baris, ekspor, lalu cek
   di game.
