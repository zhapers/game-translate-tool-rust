//! Exact Typer/Rich help output captured from the Python original (80-col).
//! Ponytail: embed strings, do not reimplement Rich rendering.

pub const ROOT: &str = r####"                                                                                
 Usage: gtrans [OPTIONS] COMMAND [ARGS]...                                      
                                                                                
 Game Translate Tool: extract -> PO -> apply.                                   
                                                                                
╭─ Options ────────────────────────────────────────────────────────────────────╮
│ --help          Show this message and exit.                                  │
╰──────────────────────────────────────────────────────────────────────────────╯
╭─ Commands ───────────────────────────────────────────────────────────────────╮
│ scan            Inventaris kandidat tanpa mengekstrak isi container.         │
│ stage           Salin hanya kandidat terpilih, verifikasi hash, tulis        │
│                 manifest.                                                    │
│ extract         Scan file bahasa, tulis PO + sidecar.                        │
│ apply           Tulis terjemahan dari PO ke file game.                       │
│ apply-edits     Terapkan delta GUI (edits/<batch_id>.json) ke PO.            │
│ validate        Cek invariant PO: uid, target kosong, token, karakter        │
│                 terlarang.                                                   │
│ export-view     Ekspor PO ke JSON ringkas untuk GUI review.                  │
│ translate       Terjemahkan msgstr kosong lewat provider, simpan ledger +    │
│                 PO.                                                          │
│ import-folder   Copy source folder or files, unpack supported archives,      │
│                 parse workspace copies.                                      │
│ build-archives  Build verified full ZIP/Unreal archives from saved workspace │
│                 projects.                                                    │
╰──────────────────────────────────────────────────────────────────────────────╯
"####;
pub const SCAN: &str = r####"                                                                                
 Usage: gtrans scan [OPTIONS] {root}                                            
                                                                                
 Inventaris kandidat tanpa mengekstrak isi container.                           
                                                                                
╭─ Arguments ──────────────────────────────────────────────────────────────────╮
│ *    root      <directory>  Folder game (read-only). [required]              │
╰──────────────────────────────────────────────────────────────────────────────╯
╭─ Options ────────────────────────────────────────────────────────────────────╮
│ --out                <path>   Laporan JSON di luar folder game.              │
│                               [default: scan-report.json]                    │
│ --json                        Cetak laporan JSON ke stdout.                  │
│ --max-seconds        <float>  Batas waktu walk; 0 memakai batas bawaan.      │
│                               [default: 0.0]                                 │
│ --help                        Show this message and exit.                    │
╰──────────────────────────────────────────────────────────────────────────────╯

"####;
pub const STAGE: &str = r####"                                                                                
 Usage: gtrans stage [OPTIONS] {report}                                         
                                                                                
 Salin hanya kandidat terpilih, verifikasi hash, tulis manifest.                
                                                                                
╭─ Arguments ──────────────────────────────────────────────────────────────────╮
│ *    report      <file>  Laporan scan terkonfirmasi. [required]              │
╰──────────────────────────────────────────────────────────────────────────────╯
╭─ Options ────────────────────────────────────────────────────────────────────╮
│ *  --dest                 <path>  Folder project di luar game. [required]    │
│    --force                        Izinkan pengulangan di folder tidak        │
│                                   kosong.                                    │
│    --allow-partial                Izinkan inventaris scan belum lengkap.     │
│    --help                         Show this message and exit.                │
╰──────────────────────────────────────────────────────────────────────────────╯

"####;
pub const EXTRACT: &str = r####"                                                                                
 Usage: gtrans extract [OPTIONS] {root}                                         
                                                                                
 Scan file bahasa, tulis PO + sidecar.                                          
                                                                                
╭─ Arguments ──────────────────────────────────────────────────────────────────╮
│ *    root      <directory>  Folder game (hasil unpack). [required]           │
╰──────────────────────────────────────────────────────────────────────────────╯
╭─ Options ────────────────────────────────────────────────────────────────────╮
│ --out      -o      <path>  File PO keluaran. [default: work/project.po]      │
│ --locale           <str>   Locale target. [default: id]                      │
│ --adapter          <str>   Id adapter. [default: larian_contentlist]         │
│ --help                     Show this message and exit.                       │
╰──────────────────────────────────────────────────────────────────────────────╯

"####;
pub const APPLY: &str = r####"                                                                                
 Usage: gtrans apply [OPTIONS] {po}                                             
                                                                                
 Tulis terjemahan dari PO ke file game.                                         
                                                                                
╭─ Arguments ──────────────────────────────────────────────────────────────────╮
│ *    po      <file>  [required]                                              │
╰──────────────────────────────────────────────────────────────────────────────╯
╭─ Options ────────────────────────────────────────────────────────────────────╮
│ --out               -o      <path>  Folder keluaran.                         │
│ --source                    <path>  Ganti source_root dari sidecar.          │
│ --in-place                          Timpa file sumber (hati-hati).           │
│ --force                             Abaikan cek hash sumber.                 │
│ --include-fuzzy                     Ikut tulis msgstr bertanda fuzzy.        │
│ --strict-identical                  Tolak target yang sama dengan sumber.    │
│ --help                              Show this message and exit.              │
╰──────────────────────────────────────────────────────────────────────────────╯

"####;
pub const APPLY_EDITS: &str = r####"                                                                                
 Usage: gtrans apply-edits [OPTIONS] {po} {edits}                               
                                                                                
 Terapkan delta GUI (edits/<batch_id>.json) ke PO.                              
                                                                                
╭─ Arguments ──────────────────────────────────────────────────────────────────╮
│ *    po         <file>  [required]                                           │
│ *    edits      <file>  [required]                                           │
╰──────────────────────────────────────────────────────────────────────────────╯
╭─ Options ────────────────────────────────────────────────────────────────────╮
│ --ledger        <path>  Path ledger TSV (default: <po>.ledger.tsv).          │
│ --view          <path>  Regenerasi view.json setelah apply.                  │
│ --help                  Show this message and exit.                          │
╰──────────────────────────────────────────────────────────────────────────────╯

"####;
pub const VALIDATE: &str = r####"                                                                                
 Usage: gtrans validate [OPTIONS] {po}                                          
                                                                                
 Cek invariant PO: uid, target kosong, token, karakter terlarang.               
                                                                                
╭─ Arguments ──────────────────────────────────────────────────────────────────╮
│ *    po      <file>  [required]                                              │
╰──────────────────────────────────────────────────────────────────────────────╯
╭─ Options ────────────────────────────────────────────────────────────────────╮
│ --strict-identical          Tolak target yang sama dengan sumber.            │
│ --help                      Show this message and exit.                      │
╰──────────────────────────────────────────────────────────────────────────────╯

"####;
pub const EXPORT_VIEW: &str = r####"                                                                                
 Usage: gtrans export-view [OPTIONS] {po}                                       
                                                                                
 Ekspor PO ke JSON ringkas untuk GUI review.                                    
                                                                                
╭─ Arguments ──────────────────────────────────────────────────────────────────╮
│ *    po      <file>  [required]                                              │
╰──────────────────────────────────────────────────────────────────────────────╯
╭─ Options ────────────────────────────────────────────────────────────────────╮
│ --out   -o      <path>  File JSON keluaran. [default: work/view.json]        │
│ --help                  Show this message and exit.                          │
╰──────────────────────────────────────────────────────────────────────────────╯

"####;
pub const TRANSLATE: &str = r####"                                                                                
 Usage: gtrans translate [OPTIONS] {po}                                         
                                                                                
 Terjemahkan msgstr kosong lewat provider, simpan ledger + PO.                  
                                                                                
╭─ Arguments ──────────────────────────────────────────────────────────────────╮
│ *    po      <file>  [required]                                              │
╰──────────────────────────────────────────────────────────────────────────────╯
╭─ Options ────────────────────────────────────────────────────────────────────╮
│ --provider           <str>                    Provider: fake (default,       │
│                                               offline) atau ollama.          │
│                                               [default: fake]                │
│ --model              <str>                    Nama model Ollama.             │
│                                               [default: translategemma:4b]   │
│ --base-url           <str>                    Alamat server Ollama.          │
│                                               [default:                      │
│                                               http://127.0.0.1:11434]        │
│ --ledger             <path>                   Path ledger TSV (default:      │
│                                               <po>.ledger.tsv).              │
│ --limit              <int range> [x>=0]       Maksimum unit yang dikirim ke  │
│                                               provider (0 = semua).          │
│                                               [default: 0]                   │
│ --concurrency        <int range> [1<=x<=16]   Jumlah worker paralel (1-16).  │
│                                               [default: 2]                   │
│ --timeout            <float range> [x>=10.0]  Batas baca respons provider    │
│                                               (detik).                       │
│                                               [default: 240.0]               │
│ --source-lang        <str>                    Kode bahasa sumber.            │
│                                               [default: en]                  │
│ --target-lang        <str>                    Kode bahasa target.            │
│                                               [default: id]                  │
│ --instruction        <str>                    Instruksi tambahan untuk prompt│
│                                               AI. Maks 4000 karakter.        │
│ --instruction-file   <path>                   File teks berisi instruksi     │
│                                               tambahan (maks 4000 karakter). │
│ --force                                       Abaikan ledger dan terjemahkan │
│                                               ulang semua unit.              │
│ --dry-run                                     Hitung saja, tanpa provider    │
│                                               dan tanpa menulis.             │
│ --help                                        Show this message and exit.    │
╰──────────────────────────────────────────────────────────────────────────────╯

"####;
pub const IMPORT_FOLDER: &str = r####"                                                                                
 Usage: gtrans import-folder [OPTIONS] {sources}...                             
                                                                                
 Copy source folder or files, unpack supported archives, parse workspace        
 copies.                                                                        
                                                                                
╭─ Arguments ──────────────────────────────────────────────────────────────────╮
│ *    sources      <path>  Source folder, or source files from one folder;    │
│                           read-only.                                         │
│                           [required]                                         │
╰──────────────────────────────────────────────────────────────────────────────╯
╭─ Options ────────────────────────────────────────────────────────────────────╮
│ *  --project                   <path>  Empty/new project workspace.          │
│                                        [required]                            │
│    --locale                    <str>   [default: id]                         │
│    --unpack     --no-unpack            [default: unpack]                     │
│    --report                    <path>  Confirmed scan JSON (optional).       │
│    --help                              Show this message and exit.           │
╰──────────────────────────────────────────────────────────────────────────────╯

"####;
pub const BUILD_ARCHIVES: &str = r####"                                                                                
 Usage: gtrans build-archives [OPTIONS] {workspace}                             
                                                                                
 Build verified full ZIP/Unreal archives from saved workspace projects.         
                                                                                
╭─ Arguments ──────────────────────────────────────────────────────────────────╮
│ *    workspace      <path>  [required]                                       │
╰──────────────────────────────────────────────────────────────────────────────╯
╭─ Options ────────────────────────────────────────────────────────────────────╮
│ *  --out         <path>  [required]                                          │
│    --help                Show this message and exit.                         │
╰──────────────────────────────────────────────────────────────────────────────╯

"####;

pub const AI_PROVIDER: &str = r####"
 Usage: gtrans ai-provider [OPTIONS]                                            
                                                                                
 Daftar model dari provider OpenAI-compatible.                                  
                                                                                
╭─ Options ────────────────────────────────────────────────────────────────────╮
│ *  --base-url       <str>    URL dasar API (mis. https://api.openai.com/v1). │
│                             [required]                                       │
│    --api-key-env    <str>    Nama env var berisi API key.                    │
│                             [default: GTRANS_API_KEY]                        │
│    --timeout        <float>  Batas waktu permintaan (detik), x>=10.0.        │
│                             [default: 60.0]                                  │
│    --json                   Cetak hasil sebagai JSON.                        │
│    --help                   Show this message and exit.                      │
╰──────────────────────────────────────────────────────────────────────────────╯
"####;
pub const AI_TRANSLATE: &str = r####"
 Usage: gtrans ai-translate [OPTIONS] {request}                                 
                                                                                
 Terjemahkan item dari file request JSON lewat provider OpenAI-compatible.      
                                                                                
╭─ Arguments ──────────────────────────────────────────────────────────────────╮
│ *    request      <file>  File JSON {"items":[{"uid","source"}]}.            │
│                          [required]                                          │
╰──────────────────────────────────────────────────────────────────────────────╯
╭─ Options ────────────────────────────────────────────────────────────────────╮
│ *  --base-url       <str>    URL dasar API (mis. https://api.openai.com/v1). │
│                             [required]                                       │
│ *  --model          <str>    Nama model. [required]                          │
│    --api-key-env    <str>    Nama env var berisi API key.                    │
│                             [default: GTRANS_API_KEY]                        │
│    --source-lang    <str>    Kode bahasa sumber. [default: en]               │
│    --target-lang    <str>    Kode bahasa target. [default: id]               │
│    --instruction    <str>    Instruksi tambahan (maks 4000 karakter).        │
│    --instruction-file <path> File teks berisi instruksi tambahan, maks 4000  │
│                             karakter.                                        │
│    --max-rpm        <int>    Batas request per menit (0 = tanpa pacing).     │
│                             [default: 0]                                     │
│    --concurrency    <int>    Jumlah worker paralel, 1<=x<=16.                │
│                             [default: 2]                                     │
│    --timeout        <float>  Batas waktu permintaan (detik), x>=10.0.        │
│                             [default: 240.0]                                 │
│    --json                   Cetak hasil sebagai JSON.                        │
│    --help                   Show this message and exit.                      │
╰──────────────────────────────────────────────────────────────────────────────╯
"####;
