use std::path::PathBuf;

// Windows resource embedding needs icons/icon.ico, but only icon.png is
// committed (as icon.png.b64, decoded before build). Generate a
// PNG-embedded ICO from it; no image crate needed for a header + PNG bytes.
fn ensure_ico() {
    let icons = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("icons");
    let ico = icons.join("icon.ico");
    if ico.exists() {
        return;
    }
    let png = match std::fs::read(icons.join("icon.png")) {
        Ok(png) => png,
        Err(_) => return, // let tauri-build report the missing icon
    };
    assert!(
        png.len() > 24 && &png[..8] == b"\x89PNG\r\n\x1a\n",
        "icons/icon.png is not a PNG"
    );
    let dim = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
    let (width, height) = (dim(16), dim(20));
    assert!(
        width <= 256 && height <= 256,
        "icons/icon.png is {width}x{height}; ICO entries cap at 256, resize it"
    );
    // ICO width/height bytes: 0 means 256.
    let byte = |d: u32| if d == 256 { 0 } else { d as u8 };
    let mut out = Vec::with_capacity(22 + png.len());
    out.extend_from_slice(&[0, 0, 1, 0, 1, 0]); // ICONDIR: reserved, type=icon, count=1
    out.extend_from_slice(&[byte(width), byte(height), 0, 0]); // entry: size, colors, reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // color planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    out.extend_from_slice(&(png.len() as u32).to_le_bytes()); // bytes in resource
    out.extend_from_slice(&22u32.to_le_bytes()); // image offset
    out.extend_from_slice(&png);
    std::fs::write(&ico, out).expect("write icons/icon.ico");
    println!("cargo:rerun-if-changed=icons/icon.png");
}

fn emit_git_hash() {
    // CI has no .git checkout guarantee for the hash we want shown;
    // GITHUB_SHA is exact there. Locally fall back to git, then "dev".
    println!("cargo:rerun-if-env-changed=GITHUB_SHA");
    let hash = std::env::var("GITHUB_SHA")
        .ok()
        .filter(|h| h.len() >= 7)
        .map(|h| h[..7].to_string())
        .or_else(|| {
            std::process::Command::new("git")
                .args(["rev-parse", "--short=7", "HEAD"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|h| !h.is_empty())
        })
        .unwrap_or_else(|| "dev".into());
    println!("cargo:rustc-env=GIT_HASH={hash}");
}

fn main() {
    emit_git_hash();
    ensure_ico();
    tauri_build::build()
}
