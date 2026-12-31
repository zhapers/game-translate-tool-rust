<div align="center">

# 🎮 game-translate-tool-rust

### Terjemahkan teks game apa pun — tanpa merusak file aslinya.

**Ekstrak → terjemahkan sesukamu → tulis kembali dalam format asli game.**

[![Rust](https://img.shields.io/badge/Rust-1.101-orange?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Tauri](https://img.shields.io/badge/GUI-Tauri%202-24C8DB?logo=tauri&logoColor=white)](https://tauri.app/)
[![Lisensi: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
[![Status](https://img.shields.io/badge/status-dalam%20pengembangan-blue)](#-status)
[![Portable](https://img.shields.io/badge/distribusi-folder%20portable-success)](#-portable-dulu)

[English](README.md) · **Bahasa Indonesia**

</div>

---

> [!NOTE]
> Ini **penulisan ulang ke Rust** dari [game-translate-tool](https://github.com/zhapers/game-translate-tool).
> Ide yang sama, format file yang sama, aturan keamanan yang sama — satu binary
> native yang cepat, tanpa Python, tanpa .NET, tanpa installer. Aplikasi
> desktopnya dirilis sebagai **folder portable**: ekstrak, jalankan, selesai.

## ✨ Kenapa tool ini ada

Kebanyakan proyek terjemahan game mati di tengah jalan, antara *"string-nya
sudah kuambil"* dan *"game-nya masih bisa jalan"*. Tool ini dibangun untuk
menutup celah itu:

- 🔒 **File game-mu hanya dibaca.** Sumber diperlakukan sebagai input tak
  tepercaya dan tidak pernah diubah kecuali kamu sendiri yang meminta
  `--in-place`.
- ⚛️ **Setiap penulisan atomik.** Crash di tengah ekspor tidak akan
  meninggalkan file setengah jadi.
- 📒 **Bisa berhenti dan lanjut kapan saja.** Ledger append-only membuat proyek
  80.000 baris bisa berhenti hari ini dan dilanjutkan minggu depan, persis dari
  titik terakhir.
- 🗂️ **Tanpa lock-in.** Terjemahan disimpan dalam file **PO/POT** standar.
  Terjemahkan manual, lewat Poedit, Weblate, Crowdin — atau biarkan AI agent
  menjalankan CLI-nya lewat `--json`.
- 🎯 **Setia byte-for-byte.** Core Rust mereproduksi output tool aslinya persis
  sama, terverifikasi terhadap 328 kasus CLI yang direkam.

## 🔄 Cara kerjanya

```mermaid
flowchart LR
    A[🎮 File game] -->|extract| B[📄 PO / POT + sidecar]
    B -->|translate| C[✍️ Terjemahanmu]
    C -->|validate| D{✅ Token aman?}
    D -->|perbaiki| C
    D -->|apply| E[📦 Format asli,<br/>siap dimuat game]
```

1. **`extract`** — file bahasa game menjadi file `.po` biasa
   (`msgid` = teks sumber, `msgctxt` = uid stabil, `msgstr` = terjemahanmu).
2. **Terjemahkan sesukamu** — edit manual, TMS, perintah `translate` bawaan
   (Ollama lokal), GUI review desktop, atau AI agent lewat CLI agent-native.
3. **`validate`** — placeholder dan token (`{name}`, `%s`, `<color>`…)
   diperiksa sebelum apa pun ditulis kembali.
4. **`apply`** — terjemahan ditulis kembali dalam format asli game, secara
   atomik, dengan backup.

## 🤖 AI translate (OpenAI-compatible)

`gtrans` bisa memakai provider OpenAI-compatible apa pun lewat HTTPS (OpenAI,
OpenRouter, Groq, atau server lokal seperti Ollama / 9Router di
`http://localhost:11434/v1`). API key dibaca dari environment variable, tidak
pernah dari argv atau log (`--api-key-env`, default `GTRANS_API_KEY`).

```sh
gtrans ai-provider --base-url https://api.openai.com/v1 --json
gtrans ai-translate request.json --base-url https://api.openai.com/v1 \
  --model gpt-4o-mini --api-key-env OPENAI_API_KEY --json
gtrans translate work/project.po --provider openai \
  --base-url http://localhost:11434/v1 --model llama3.1 --json
```

Provider `ollama` khusus sudah dihapus; pakai `--provider openai` dengan
`--base-url http://localhost:11434/v1`. Alias provider: `openai`,
`openai-compatible`, `openrouter`, `groq`.

Instruksi tambahan: `translate` dan `ai-translate` menerima
`--instruction "<teks>"` atau `--instruction-file <path>` (maksimal 4000
karakter). Teks disisipkan ke prompt AI setelah instruksi dasar dan sebelum
aturan placeholder strict. Keduanya bisa digabung (file dulu, lalu
`--instruction`). Kosong atau tidak diisi berarti prompt tidak berubah:

```sh
gtrans ai-translate request.json --base-url https://api.openai.com/v1 \
  --model gpt-4o-mini --instruction "Pakai istilah menu game santai" --json
gtrans translate work/project.po --provider openai \
  --base-url http://localhost:11434/v1 --model llama3.1 \
  --instruction-file prompt-extra.txt --json
```

## 🧩 Format yang didukung

| Format | Game / engine | Tulis kembali |
|---|---|---|
| `.loca` | Larian (Divinity: Original Sin 2) | Byte-preserving |
| `.w3strings` | The Witcher 3 | Dibangun ulang |
| `.locres` | Unreal Engine | Dibangun ulang |
| `*_xml.pak` | Kingdom Come: Deliverance | Dibangun ulang |
| `.csv` | Generik | Dibangun ulang |
| `.json` | Generik | Dibangun ulang |
| `.lua` | Generik (tabel string Lua, mis. `strings.lua` DST / localization Balatro) | Dibangun ulang (hanya literal string) |
| `.po` | gettext native | Dibangun ulang |

Arsip (ZIP, PAK berbasis ZIP, BA2 GNRL, Unreal Pak yang didukung lewat
[repak](https://github.com/trumank/repak)) juga bisa diimpor dan dibangun
ulang. Menambah format baru cukup dengan menulis satu adapter.

> Tujuan jangka panjangnya sederhana tapi ambisius: **buat semua game bisa
> diterjemahkan.** Hari ini delapan adapter. Seharusnya tujuh puluh.

## 🖥️ Dua antarmuka, satu engine

- **CLI (`gtrans`)** — `scan`, `stage`, `extract`, `apply`, `apply-edits`,
  `validate`, `export-view`, `translate`, `import-folder`, `build-archives`.
  Semua perintah mendukung output `--json` aditif dengan exit code
  deterministik, jadi script dan AI agent bisa menjalankannya dengan andal.
- **GUI desktop (Tauri)** — jendela review untuk membaca teks sumber dan
  terjemahan berdampingan dan memperbaikinya langsung. GUI berbicara ke engine
  yang sama lewat kontrak `view.json` → delta JSON, bukan jalur data sendiri.

## 📦 Portable dulu

Tanpa installer. Tanpa Python. Tanpa runtime .NET. Rilisnya satu folder:

```text
GTrans/
  GTrans.exe        ← aplikasi desktop, klik dua kali ini
  gtrans.exe        ← engine CLI
  work/             ← proyekmu, dibuat saat runtime
  README.txt
```

Data proyek tinggal di samping executable, tidak menyebar ke sistemmu.
Hapus foldernya, selesai.

## 🚀 Mulai cepat (dari source)

```bash
git clone https://github.com/zhapers/game-translate-tool-rust.git
cd game-translate-tool-rust

# Engine CLI
cargo build --release
./target/release/gtrans --help
```

```powershell
# Alur dasar (folder game harus sudah diekstrak)
gtrans extract path\ke\game -o work\project.po
# terjemahkan work\project.po — manual, TMS, GUI, atau agent
gtrans validate work\project.po
gtrans apply work\project.po -o work\project-out
```

> [!WARNING]
> `extract` menolak menimpa PO yang sudah ada, dan ekspor normal menolak
> menulis ke folder sumber. Itu disengaja. Menulis langsung ke sumber butuh
> `--in-place` — jangan pakai tanpa backup.

## 🛠️ Pengembangan

AI agent: baca [AGENTS.md](AGENTS.md) dulu — peta repo, perintah build
persis, dan aturan kerasnya ada di sana.

```text
rust/app/        Engine CLI (gtrans)
rust/gui/ui/     Frontend, vanilla HTML/CSS/JS
rust/gui/src-tauri/  Shell desktop Tauri 2
rust/skills/     Skill agent untuk menjalankan CLI
rust/*.md        Peta port, keputusan (ADR), desain CLI, handoff
```

**Edit di desktop, build di CI.** Hasil build besar, jadi repo ini
source-only (`target/` dan zip di-gitignore, jangan pernah commit):

1. Clone, edit, push ke `main`.
2. GitHub Actions (`windows-portable`) membangun zip portable Windows
   otomatis di setiap push ke `main`.
3. Download `GT-Review-windows-portable.zip` dari **Artifacts** run-nya
   (tab Actions → run terbaru). Ekstrak, jalankan `GT-Review.exe`.
4. Push tag (`v0.1.0`) untuk **GitHub Release** permanen dengan zip
   terlampir. Artifact = tiap push, sementara. Release = bertag, disimpan.

Build lokal: `cargo test` di `rust/app`, `cargo build --release` di
`rust/app` dan `rust/gui/src-tauri` (decode icon dulu — lihat
[AGENTS.md](AGENTS.md#icon)).

## 📊 Status

Status jujur, tanpa marketing:

- ✅ **Core CLI Rust** — 10 perintah selesai diport dan terhubung; replay 328
  kasus terekam dari tool asli lolos **328/328** dengan fallback 0%.
- ✅ **`--json` di semua perintah** — pengganti agent-native untuk server MCP
  lama (dihapus di penulisan ulang ini, dengan sengaja).
- 🚧 **GUI desktop Tauri** — sedang dikembangkan.
- 🚧 **Rilis portable Windows** — CI membangun zip di setiap push ke
  `main` (Actions → Artifacts); build bertag menjadi GitHub Release.
  Zip pertama menunggu uji di PC sungguhan.
- ⏳ **Belum:** adapter tambahan (Unity, Bethesda, RPG Maker, Ren'Py…),
  konfirmasi in-game di game sungguhan.

## 🤖 Dibangun bersama AI, secara jujur

Proyek ini dirancang dan ditulis bersama AI agent — arsitektur, adapter,
pengerasan keamanan, dan tes regresi — dengan manusia yang menentukan scope,
meninjau setiap hasil, dan menolak apa pun yang tidak bisa diverifikasi.
Fixture tes ditulis dari nol, tidak pernah disalin dari game.

Itu juga keterbatasan jujurnya: sepasang mata manusia kedua sangat berharga.

## 🤝 Berkontribusi

Kontribusi yang berguna, urut dari dampak terbesar:

1. **Adapter baru** untuk format yang belum bisa dibaca GT.
2. **Konfirmasi in-game** bahwa output `apply` benar-benar dimuat game milikmu.
3. **Laporan bug** dengan nama format dan reproduksi minimal.
4. **Kualitas terjemahan** — glosarium, aturan gaya, output Bahasa Indonesia.

Lihat [CONTRIBUTING.md](CONTRIBUTING.md) untuk memulai. Patch kasar diterima;
laporan satu baris bahwa adapter rusak juga diterima.

## 📄 Lisensi

[MIT](LICENSE) © 2026 zhapers. Komponen pihak ketiga (termasuk repak) tetap
dengan lisensinya masing-masing — lihat `THIRD_PARTY_NOTICES.txt` di paket rilis.

<div align="center">

**Buat semua game bisa diterjemahkan.** 🎮🌍

</div>
