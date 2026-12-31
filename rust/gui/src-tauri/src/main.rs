// GT Review (Tauri). GUI never writes PO or view.json itself: it writes
// edit-delta JSON + save journal, then spawns the gtrans engine
// (apply-edits / export-view / import-folder / scan / apply /
// build-archives), same contract as the Avalonia GUI it replaces.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Serialize)]
struct EngineResult {
    code: i32,
    stdout: String,
    stderr: String,
}

fn engine_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(p) = std::env::var("GTRANS_ENGINE") {
        out.push(PathBuf::from(p));
    }
    let exe_name = if cfg!(windows) { "gtrans.exe" } else { "gtrans" };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            out.push(dir.join("gtrans-engine").join(exe_name));
            out.push(dir.join("..").join("gtrans-engine").join(exe_name));
            out.push(dir.join("..").join("..").join("gtrans-engine").join(exe_name));
            out.push(dir.join(exe_name));
            // Dev layout: rust/gui/src-tauri/target/<profile>/ next to rust/app
            out.push(dir.join("../../../app/target/release").join(exe_name));
            out.push(dir.join("../../../app/target/debug").join(exe_name));
        }
    }
    out.push(PathBuf::from(exe_name)); // PATH
    out
}

#[tauri::command]
fn engine_path() -> Option<String> {
    for c in engine_candidates() {
        if c.components().count() > 1 {
            if c.is_file() {
                return Some(c.to_string_lossy().into_owned());
            }
        } else if which(&c).is_some() {
            return Some(c.to_string_lossy().into_owned());
        }
    }
    None
}

fn which(name: &Path) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

#[tauri::command]
async fn run_engine(args: Vec<String>, cwd: Option<String>, timeout_secs: u64, api_key: Option<String>, cancel_key: Option<String>) -> Result<EngineResult, String> {
    tauri::async_runtime::spawn_blocking(move || run_engine_blocking(args, cwd, timeout_secs, api_key, cancel_key))
        .await
        .map_err(|e| e.to_string())?
}

// key -> pid of engine child currently running, so cancel_engine can kill it now.
static ACTIVE: std::sync::Mutex<std::collections::BTreeMap<String, u32>> = std::sync::Mutex::new(std::collections::BTreeMap::new());

struct ActiveGuard(String);
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        if let Ok(mut m) = ACTIVE.lock() {
            m.remove(&self.0);
        }
    }
}

#[tauri::command]
fn cancel_engine(cancel_key: String) -> bool {
    let pid = match ACTIVE.lock() {
        Ok(m) => m.get(&cancel_key).copied(),
        Err(_) => None,
    };
    let Some(pid) = pid else { return false; };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        return Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(0x0800_0000)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok();
    }
    #[cfg(not(windows))]
    {
        Command::new("kill").args(["-9", &pid.to_string()]).status().is_ok()
    }
}

fn run_engine_blocking(args: Vec<String>, cwd: Option<String>, timeout_secs: u64, api_key: Option<String>, cancel_key: Option<String>) -> Result<EngineResult, String> {
    let engine = engine_path().ok_or("gtrans engine not found (set GTRANS_ENGINE or put gtrans on PATH)")?;
    let mut cmd = Command::new(&engine);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(d) = cwd.filter(|d| !d.is_empty()) {
        cmd.current_dir(d);
    }
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        cmd.env("GTRANS_API_KEY", key);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| format!("cannot start {engine}: {e}"))?;
    let _active_guard = cancel_key.filter(|k| !k.is_empty()).map(|k| {
        if let Ok(mut m) = ACTIVE.lock() {
            m.insert(k.clone(), child.id());
        }
        ActiveGuard(k)
    });
    let mut out_pipe = child.stdout.take().unwrap();
    let mut err_pipe = child.stderr.take().unwrap();
    let out_thread = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out_pipe.read_to_string(&mut s);
        s
    });
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err_pipe.read_to_string(&mut s);
        s
    });
    let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(1));
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(-1),
            Ok(None) => {
                if Instant::now() > deadline {
                    let _ = child.kill(); // shortcut: kills engine only, not tree; engine spawns no long-lived children except repak
                    let _ = child.wait();
                    return Ok(EngineResult {
                        code: -1,
                        stdout: out_thread.join().unwrap_or_default().trim().into(),
                        stderr: format!("timed out (minutes: {})", timeout_secs / 60),
                    });
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("{engine}: {e}")),
        }
    };
    Ok(EngineResult {
        code,
        stdout: out_thread.join().unwrap_or_default().trim().into(),
        stderr: err_thread.join().unwrap_or_default().trim().into(),
    })
}

#[tauri::command]
fn read_text(path: String) -> Result<String, String> {
    std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))
}

/// Atomic write: tmp in same folder + fsync + rename (delta/journal shape).
#[tauri::command]
fn write_text_atomic(path: String, content: String) -> Result<(), String> {
    use std::io::Write;
    let p = Path::new(&path);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let tmp = p.with_extension(format!("tmp-{}", std::process::id()));
    {
        let mut f = std::fs::File::create(&tmp)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.write_all(content.as_bytes())
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.sync_all()
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
    }
    std::fs::rename(&tmp, p)
        .map_err(|e| format!("{} -> {path}: {e}", tmp.display()))
}

#[tauri::command]
fn path_exists(path: String) -> bool {
    Path::new(&path).exists()
}

#[tauri::command]
fn is_dir_empty(path: String) -> Result<bool, String> {
    let mut it = std::fs::read_dir(&path).map_err(|e| format!("{path}: {e}"))?;
    Ok(it.next().is_none())
}

#[tauri::command]
fn list_dir(path: String) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for e in std::fs::read_dir(&path).map_err(|e| format!("{path}: {e}"))? {
        let e = e.map_err(|e| format!("{path}: {e}"))?;
        names.push(e.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

#[tauri::command]
fn remove_file(path: String) -> Result<(), String> {
    std::fs::remove_file(&path).map_err(|e| format!("{path}: {e}"))
}

#[tauri::command]
fn move_path(from: String, to: String) -> Result<(), String> {
    std::fs::rename(&from, &to).map_err(|e| format!("{from} -> {to}: {e}"))
}

#[tauri::command]
fn make_dir(path: String) -> Result<(), String> {
    std::fs::create_dir_all(&path).map_err(|e| format!("{path}: {e}"))
}

#[tauri::command]
fn file_sha256(path: String) -> Result<String, String> {
    let bytes = std::fs::read(&path).map_err(|e| format!("{path}: {e}"))?;
    Ok(format!("{:x}", Sha256::digest(&bytes)))
}

#[tauri::command]
fn open_path(path: String) -> Result<(), String> {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("explorer");
        c.arg(&path);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(&path);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(&path);
        c
    };
    cmd.spawn().map(|_| ()).map_err(|e| format!("{path}: {e}"))
}

/// Portable root: folder containing the GUI exe. work/ lives here,
/// created at runtime. Dev builds (target/debug|release) resolve to
/// rust/gui so the repo tree stays clean-ish.
#[tauri::command]
fn portable_root() -> String {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let s = dir.to_string_lossy().replace('\\', "/");
            if s.contains("/target/debug") || s.contains("/target/release") {
                if let Some(i) = s.rfind("/src-tauri/target") {
                    return s[..i].to_string();
                }
            }
            return dir.to_string_lossy().into_owned();
        }
    }
    ".".into()
}

#[tauri::command]
fn build_info() -> String {
    format!("v{} ({})", env!("CARGO_PKG_VERSION"), env!("GIT_HASH"))
}

#[tauri::command]
fn startup_view_arg() -> Option<String> {
    std::env::args().skip(1).find(|a| !a.starts_with('-'))
}

/* ---------- DPAPI secret storage (API key at rest) ---------- */
#[cfg(windows)]
fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
#[cfg(windows)]
fn from_hex(s: &str) -> Result<Vec<u8>, String> {
    if s.len() % 2 != 0 || !s.is_ascii() { return Err("blob hex tidak valid".into()); }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| "blob hex tidak valid".to_string())).collect()
}

#[cfg(windows)]
fn dpapi_protect(data: &[u8]) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CRYPT_INTEGER_BLOB};
    let mut input = data.to_vec();
    let blob_in = CRYPT_INTEGER_BLOB { cbData: input.len() as u32, pbData: input.as_mut_ptr() };
    let mut blob_out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    // CRYPTPROTECT_UI_FORBIDDEN = 0x1; no entropy, no prompt.
    let ok = unsafe {
        CryptProtectData(&blob_in, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0x1, &mut blob_out)
    };
    if ok == 0 { return Err("CryptProtectData gagal".into()); }
    let out = if blob_out.cbData == 0 || blob_out.pbData.is_null() { Vec::new() }
      else { unsafe { std::slice::from_raw_parts(blob_out.pbData, blob_out.cbData as usize).to_vec() } };
    if !blob_out.pbData.is_null() { unsafe { LocalFree(blob_out.pbData as _); } }
    Ok(out)
}

#[cfg(windows)]
fn dpapi_unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB};
    let mut input = data.to_vec();
    let blob_in = CRYPT_INTEGER_BLOB { cbData: input.len() as u32, pbData: input.as_mut_ptr() };
    let mut blob_out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    let ok = unsafe {
        CryptUnprotectData(&blob_in, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0x1, &mut blob_out)
    };
    if ok == 0 { return Err("CryptUnprotectData gagal".into()); }
    let out = if blob_out.cbData == 0 || blob_out.pbData.is_null() { Vec::new() }
      else { unsafe { std::slice::from_raw_parts(blob_out.pbData, blob_out.cbData as usize).to_vec() } };
    if !blob_out.pbData.is_null() { unsafe { LocalFree(blob_out.pbData as _); } }
    Ok(out)
}

#[tauri::command]
fn secret_protect(text: String) -> Result<String, String> {
    #[cfg(windows)]
    { return dpapi_protect(text.as_bytes()).map(|b| to_hex(&b)); }
    #[cfg(not(windows))]
    { let _ = text; Err("DPAPI hanya tersedia di Windows".into()) }
}

#[tauri::command]
fn secret_unprotect(blob_hex: String) -> Result<String, String> {
    #[cfg(windows)]
    {
        let bytes = from_hex(&blob_hex)?;
        let plain = dpapi_unprotect(&bytes)?;
        return String::from_utf8(plain).map_err(|_| "secret bukan UTF-8 valid".to_string());
    }
    #[cfg(not(windows))]
    { let _ = blob_hex; Err("DPAPI hanya tersedia di Windows".into()) }
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            engine_path,
            run_engine,
            cancel_engine,
            read_text,
            write_text_atomic,
            path_exists,
            is_dir_empty,
            list_dir,
            remove_file,
            move_path,
            make_dir,
            file_sha256,
            open_path,
            startup_view_arg,
            build_info,
            portable_root,
            secret_protect,
            secret_unprotect
        ])
        .run(tauri::generate_context!())
        .expect("error while running GT Review");
}
