//! Nye udgaver af VideoHunter selv, fra projektets side på GitHub.
//!
//! Kun en exe fra vores eget projekt, hvis SHA-256 passer med den, GitHub oplyser, bliver sat ind.
//! Windows lader en exe, der kører, blive omdøbt: den gamle lægges til side, og den nye tager dens navn.

use crate::link;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

const LATEST: &str = "https://api.github.com/repos/Videoscheat13/VideoHunter/releases/latest";
const FILES: &str = "https://github.com/Videoscheat13/VideoHunter/releases/download/";
const NAME: &str = "VideoHunter.exe";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const BIGGEST: u64 = 200 << 20;

#[derive(Clone, Debug, PartialEq)]
pub struct New {
    pub version: String,
    url: String,
    sha256: String,
}

/// Hvor programmet blev startet fra. Huskes fra starten, for filen skifter navn under opdateringen.
pub fn own_exe() -> PathBuf {
    static EXE: OnceLock<PathBuf> = OnceLock::new();
    EXE.get_or_init(|| std::env::current_exe().unwrap_or_else(|_| NAME.into())).clone()
}

/// En udgave direkte fra cargo skal ikke skifte sig selv ud.
pub fn is_dev_build() -> bool {
    own_exe().to_string_lossy().to_lowercase().contains(r"\target\release\")
}

fn numbers(version: &str) -> Option<[u32; 3]> {
    let n: Vec<u32> = version.trim_start_matches('v').split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    n.try_into().ok()
}

fn get(url: &str, limit: Duration) -> Result<ureq::Body, String> {
    // Windows' egen TLS, så der ikke skal bygges noget i C.
    let tls = ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls).build();
    let agent: ureq::Agent = ureq::Agent::config_builder().tls_config(tls).timeout_connect(Some(Duration::from_secs(15))).timeout_global(Some(limit)).build().into();
    match agent.get(url).header("User-Agent", "VideoHunter").call() {
        Ok(r) => Ok(r.into_body()),
        Err(ureq::Error::StatusCode(403 | 429)) => Err("GitHub is busy. Try again in an hour.".into()),
        Err(ureq::Error::StatusCode(n)) => Err(format!("GitHub answered with error {n}.")),
        Err(_) => Err("GitHub could not be reached. Check your internet connection.".into()),
    }
}

/// Den nyeste udgave, hvis den er nyere end denne.
pub fn check() -> Result<Option<New>, String> {
    let text = get(LATEST, Duration::from_secs(20))?.read_to_string().map_err(|e| format!("GitHub’s answer could not be read: {e}"))?;
    newest(&text, VERSION)
}

fn newest(text: &str, mine: &str) -> Result<Option<New>, String> {
    let v: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
    let version = v["tag_name"].as_str().unwrap_or_default().trim_start_matches('v');
    let (Some(theirs), Some(ours)) = (numbers(version), numbers(mine)) else { return Err("GitHub’s answer could not be understood.".into()) };
    if theirs <= ours {
        return Ok(None);
    }
    let file = v["assets"].as_array().into_iter().flatten().find(|a| a["name"] == NAME);
    let found = file.and_then(|a| {
        let url = a["browser_download_url"].as_str().filter(|u| u.starts_with(FILES))?;
        let sha = a["digest"].as_str()?.strip_prefix("sha256:").filter(|h| h.len() == 64)?;
        Some(New { version: version.into(), url: url.into(), sha256: sha.to_lowercase() })
    });
    found.map(Some).ok_or(format!("Version {version} is out, but its file could not be verified, so it was not installed."))
}

/// Kun ét vindue ad gangen må røre filerne.
fn lock() -> Option<File> {
    fs::create_dir_all(link::home()).ok()?;
    OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(link::home().join("update.lock")).ok()
}

/// Læser det hele, skriver det til `to`, og giver dets SHA-256.
fn copy(mut from: impl Read, to: &mut impl Write, mut progress: impl FnMut(u64)) -> std::io::Result<String> {
    let (mut hash, mut buf, mut done) = (Sha256::new(), vec![0; 128 * 1024], 0);
    loop {
        let n = from.read(&mut buf)?;
        if n == 0 {
            return Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect());
        }
        hash.update(&buf[..n]);
        to.write_all(&buf[..n])?;
        done += n as u64;
        progress(done);
    }
}

/// Henter den nye exe, tjekker den og sætter den i stedet for `exe`. Den bruges fra næste start.
pub fn install(new: &New, exe: &Path, mut progress: impl FnMut(f32)) -> Result<(), String> {
    let _mine = lock().ok_or("Another VideoHunter window is already updating.")?;
    // Et andet vindue kan have gjort det.
    if File::open(exe).and_then(|f| copy(f, &mut std::io::sink(), |_| {})).is_ok_and(|h| h == new.sha256) {
        return Ok(());
    }
    let fresh = beside(exe, "new");
    let result = download(new, &fresh, &mut progress).and_then(|()| swap(exe, &fresh));
    if result.is_err() {
        let _ = fs::remove_file(&fresh);
    }
    result
}

fn download(new: &New, to: &Path, progress: &mut impl FnMut(f32)) -> Result<(), String> {
    let body = get(&new.url, Duration::from_secs(600))?;
    let size = body.content_length().unwrap_or(0);
    let mut file = File::create(to).map_err(|_| "VideoHunter isn’t allowed to update itself in this folder. Move it to another folder, such as Downloads.")?;
    let hash = copy(body.into_reader().take(BIGGEST), &mut file, |done| progress(if size > 0 { done as f32 / size as f32 } else { 0.0 }))
        .and_then(|h| file.sync_all().map(|()| h))
        .map_err(|e| format!("The download stopped, so nothing was changed: {e}"))?;
    if hash == new.sha256 { Ok(()) } else { Err("The download was damaged, so nothing was changed.".into()) }
}

fn stem(exe: &Path) -> String {
    exe.file_stem().map_or("VideoHunter".into(), |s| s.to_string_lossy().into_owned())
}
fn beside(exe: &Path, kind: &str) -> PathBuf {
    exe.with_file_name(format!("{}.{kind}.exe", stem(exe)))
}
/// Navnene til de gamle udgaver. Der skal flere til, hvis en ældre stadig kører.
fn aside(exe: &Path) -> impl Iterator<Item = PathBuf> {
    (1..10).map(move |n| beside(exe, &if n == 1 { "old".into() } else { format!("old-{n}") }))
}

fn swap(exe: &Path, fresh: &Path) -> Result<(), String> {
    let no = |e: std::io::Error| format!("The new version could not be put in place, so nothing was changed: {e}");
    let old = aside(exe).find(|p| !p.exists() || fs::remove_file(p).is_ok()).ok_or("Close the other VideoHunter windows, and try again.")?;
    fs::rename(exe, &old).map_err(no)?;
    fs::rename(fresh, exe).map_err(|e| {
        let _ = fs::rename(&old, exe);
        no(e)
    })
}

/// Fjerner det, en tidligere opdatering efterlod. Giver, om alt er væk.
pub fn tidy(exe: &Path) -> bool {
    let Some(_mine) = lock() else { return false };
    aside(exe).chain([beside(exe, "new")]).filter(|p| p.is_file()).all(|p| fs::remove_file(p).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kun_vores_egen_nyere_exe_bliver_taget() {
        let sha = "AB".repeat(32);
        let answer = |tag: &str, name: &str, url: &str, digest: &str| format!(r#"{{"tag_name":"{tag}","assets":[{{"name":"x.zip"}},{{"name":"{name}","browser_download_url":"{url}","digest":"{digest}"}}]}}"#);
        let (url, digest) = (format!("{FILES}v4.10.0/{NAME}"), format!("sha256:{sha}"));
        let n = newest(&answer("v4.10.0", NAME, &url, &digest), "4.9.9").unwrap().unwrap();
        assert_eq!(n, New { version: "4.10.0".into(), url: url.clone(), sha256: sha.to_lowercase() });
        for mine in ["4.10.0", "4.10.1", "5.0.0"] {
            assert_eq!(newest(&answer("v4.10.0", NAME, &url, &digest), mine), Ok(None), "{mine}");
        }
        for (tag, name, url, digest) in [
            ("v4.10.0", NAME, "https://github.com/en-anden/VideoHunter/releases/download/v4.10.0/VideoHunter.exe", digest.as_str()),
            ("v4.10.0", NAME, &url.replace("https", "http"), &digest),
            ("v4.10.0", NAME, &url, ""),
            ("v4.10.0", NAME, &url, "sha256:kort"),
            ("v4.10.0", "Andet.exe", &url, &digest),
            ("nyeste", NAME, &url, &digest),
        ] {
            assert!(newest(&answer(tag, name, url, digest), "4.1.0").is_err(), "{tag} {name} {url} {digest}");
        }
        assert!(newest("<html>", "4.1.0").is_err() && newest("{}", "4.1.0").is_err());
    }

    #[test]
    #[ignore]
    fn net_ny_exe_saettes_ind() {
        let dir = PathBuf::from(std::env::var("VH_OUT").unwrap()).join("opdatering");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join(NAME);
        let names = || {
            let mut n: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
            n.sort();
            n
        };
        let url = std::env::var("VH_TEST").unwrap() + "/a.mp4";
        let mut data = Vec::new();
        let sha256 = copy(get(&url, Duration::from_secs(20)).unwrap().into_reader(), &mut data, |_| {}).unwrap();
        fs::write(&exe, "gammel").unwrap();
        fs::write(dir.join("VideoHunter.old noter.exe"), "brugerens egen").unwrap();
        let good = New { version: "9.0.0".into(), url: url.clone(), sha256 };

        // Forkert indhold, ingen fil og et andet vindue i gang: intet er ændret.
        for bad in [New { sha256: "0".repeat(64), ..good.clone() }, New { url: url.replace("a.mp4", "findes-ikke"), ..good.clone() }] {
            assert!(install(&bad, &exe, |_| {}).is_err());
        }
        let other = lock().unwrap();
        assert!(install(&good, &exe, |_| {}).unwrap_err().contains("Another") && !tidy(&exe));
        drop(other);
        assert_eq!((fs::read(&exe).unwrap(), names().len()), (b"gammel".to_vec(), 2));

        let mut last = 0.0;
        install(&good, &exe, |p| last = p).unwrap();
        assert_eq!((fs::read(&exe).unwrap() == data, last), (true, 1.0));
        assert_eq!(fs::read(dir.join("VideoHunter.old.exe")).unwrap(), b"gammel");
        install(&good, &exe, |_| panic!("den er der allerede")).unwrap();
        assert!(tidy(&exe));
        assert_eq!(names(), [NAME, "VideoHunter.old noter.exe"]);
    }
}
