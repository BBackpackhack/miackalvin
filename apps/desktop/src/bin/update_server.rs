//! Self-test helper: a local fake update server.
//!
//! `miackalvin-update-server <dir> <seconds>` generates a throwaway minisign
//! key pair (never written anywhere but `<dir>`), builds two releases and
//! serves them on 127.0.0.1 until killed or `<seconds>` have passed:
//!
//! * `GET /stable/latest.json` → 9.9.9, an AppImage-shaped artifact with a
//!   valid signature (the trusted comment carries the version, as the Tauri
//!   CLI writes it);
//! * `GET /beta/latest.json` → 9.9.10-beta.1, whose artifact was **tampered
//!   with** after signing: the updater must reject it;
//! * `GET /artifacts/<name>` → the artifacts, streamed in chunks so the app
//!   sees several progress events.
//!
//! It also writes the "installed app" the update is applied to
//! (`<dir>/installed/Miackalvin.AppImage`, a copy — the running binary is
//! never touched) and finally `<dir>/update-setup.json` describing all of it
//! (endpoint with a `{{channel}}` placeholder, public key, paths). Every
//! request path is appended to `<dir>/requests.log`.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const STABLE: &str = "9.9.9";
const BETA: &str = "9.9.10-beta.1";

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(dir), secs) = (args.next(), args.next()) else {
        eprintln!("usage: miackalvin-update-server <dir> [seconds]");
        std::process::exit(2);
    };
    let secs: u64 = secs.and_then(|s| s.parse().ok()).unwrap_or(300);
    if let Err(e) = run(Path::new(&dir), Duration::from_secs(secs)) {
        eprintln!("update-server: {e}");
        std::process::exit(1);
    }
}

/// Deterministic filler so the artifact is large enough for several chunks.
fn artifact(label: &str, len: usize) -> Vec<u8> {
    let mut out = b"\x7fELF\x02\x01\x01\0".to_vec(); // AppImages are ELF executables
    out.extend_from_slice(label.as_bytes());
    let mut x: u32 = 0x9e37_79b9;
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        out.push((x & 0xff) as u8);
    }
    out
}

fn sign(
    kp: &minisign::KeyPair,
    data: &[u8],
    file: &str,
    version: &str,
) -> Result<String, String> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    let trusted = format!("timestamp:{ts}\tfile:{file}\tversion:{version}");
    let sig = minisign::sign(
        Some(&kp.pk),
        &kp.sk,
        std::io::Cursor::new(data),
        Some(&trusted),
        Some("signature from the Miackalvin self-test key"),
    )
    .map_err(|e| e.to_string())?;
    Ok(B64.encode(sig.to_string()))
}

fn manifest(version: &str, notes: &str, url: &str, signature: &str) -> serde_json::Value {
    let platform = json!({ "url": url, "signature": signature });
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    };
    let arch = std::env::consts::ARCH;
    json!({
        "version": version,
        "notes": notes,
        "pub_date": "2026-11-30T12:00:00Z",
        "platforms": {
            format!("{os}-{arch}"): platform,
            format!("{os}-{arch}-appimage"): platform,
        },
    })
}

struct Site {
    stable: Vec<u8>,
    beta: Vec<u8>,
    good: Vec<u8>,
    tampered: Vec<u8>,
    log: PathBuf,
}

fn run(dir: &Path, lifetime: Duration) -> Result<(), String> {
    let e = |e: &dyn std::fmt::Display| e.to_string();
    std::fs::create_dir_all(dir.join("installed")).map_err(|x| e(&x))?;
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|x| e(&x))?;
    let port = listener.local_addr().map_err(|x| e(&x))?.port();
    let base = format!("http://127.0.0.1:{port}");

    let kp = minisign::KeyPair::generate_unencrypted_keypair().map_err(|x| e(&x))?;
    let pubkey = B64.encode(kp.pk.to_box().map_err(|x| e(&x))?.to_string());

    let good = artifact("Miackalvin 9.9.9 (self-test update)", 300 * 1024);
    let good_sig = sign(&kp, &good, "Miackalvin_9.9.9_amd64.AppImage", STABLE)?;
    let beta = artifact("Miackalvin 9.9.10-beta.1 (self-test update)", 200 * 1024);
    let beta_sig = sign(&kp, &beta, "Miackalvin_9.9.10-beta.1_amd64.AppImage", BETA)?;
    // One flipped byte after signing: what a compromised mirror would serve.
    let mut tampered = beta;
    let at = tampered.len() - 100;
    tampered[at] ^= 0x01;

    let installed = dir.join("installed/Miackalvin.AppImage");
    let original = artifact("Miackalvin 0.1.0 (installed)", 64 * 1024);
    std::fs::write(&installed, &original).map_err(|x| e(&x))?;
    std::fs::write(dir.join("installed.orig"), &original).map_err(|x| e(&x))?;
    std::fs::write(dir.join("good.AppImage"), &good).map_err(|x| e(&x))?;

    let stable_manifest = manifest(
        STABLE,
        "Self-test release notes.\n\n- Faster startup\n- <b>not HTML</b>",
        &format!("{base}/artifacts/good.AppImage"),
        &good_sig,
    );
    let beta_manifest = manifest(
        BETA,
        "Tampered beta (must be rejected).",
        &format!("{base}/artifacts/tampered.AppImage"),
        &beta_sig,
    );
    let site = Arc::new(Site {
        stable: stable_manifest.to_string().into_bytes(),
        beta: beta_manifest.to_string().into_bytes(),
        good,
        tampered,
        log: dir.join("requests.log"),
    });

    let setup = json!({
        "endpoint": format!("{base}/{{{{channel}}}}/latest.json"),
        "pubkey": pubkey,
        "target": installed,
        "original": dir.join("installed.orig"),
        "good": dir.join("good.AppImage"),
        "stable": STABLE,
        "beta": BETA,
        "requests": dir.join("requests.log"),
    });
    // Written last (atomically): its existence means "ready".
    let tmp = dir.join("update-setup.json.tmp");
    std::fs::write(&tmp, setup.to_string()).map_err(|x| e(&x))?;
    std::fs::rename(&tmp, dir.join("update-setup.json")).map_err(|x| e(&x))?;
    eprintln!("update-server: listening on {base}");

    let deadline = Instant::now() + lifetime;
    std::thread::spawn(move || {
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        std::process::exit(0);
    });
    for stream in listener.incoming().flatten() {
        let site = Arc::clone(&site);
        std::thread::spawn(move || {
            if let Err(err) = serve(&site, stream) {
                eprintln!("update-server: {err}");
            }
        });
    }
    Ok(())
}

fn serve(site: &Site, mut stream: TcpStream) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    // drain the headers
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h)? == 0 || h == "\r\n" || h == "\n" {
            break;
        }
    }
    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&site.log)
    {
        let _ = writeln!(f, "{path}");
    }
    let (status, ctype, body): (&str, &str, &[u8]) = match path.as_str() {
        "/stable/latest.json" => ("200 OK", "application/json", &site.stable),
        "/beta/latest.json" => ("200 OK", "application/json", &site.beta),
        "/artifacts/good.AppImage" => ("200 OK", "application/octet-stream", &site.good),
        "/artifacts/tampered.AppImage" => ("200 OK", "application/octet-stream", &site.tampered),
        _ => ("404 Not Found", "text/plain", b"not found"),
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    for chunk in body.chunks(32 * 1024) {
        stream.write_all(chunk)?;
        stream.flush()?;
        std::thread::sleep(Duration::from_millis(15));
    }
    Ok(())
}
