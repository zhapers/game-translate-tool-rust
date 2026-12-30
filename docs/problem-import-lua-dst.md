# Problem: import `strings.lua` gagal, terjemahan DST tidak tampil di game

Laporan buat AI/agent berikutnya. Baca `AGENTS.md` di root repo dulu.
Panggil user **Sul**.

Status: **aktif** (2026-12-30). Adapter Lua masih tahap riset.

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

## Langkah berikutnya

1. Riset format `strings.lua` dan pilihan parser. File game dianggap
   untrusted dan tidak boleh dieksekusi.
2. Tambah adapter Lua yang byte-preserving, dengan uid yang cocok dengan
   `msgctxt` di `.po` resmi DST (mis.
   `STRINGS.UI.SERVERCREATIONSCREEN.PLAYSTYLE_TITLE`).
3. Tes import `strings.lua`, terjemahkan beberapa baris, ekspor, lalu cek
   di game.
