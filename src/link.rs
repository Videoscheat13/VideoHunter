//! Knappen i Chrome og Edge, og links, der kommer udefra, til det vindue, der allerede er åbent.
//!
//! Udvidelsen taler kun med VideoHunter gennem browserens "native messaging": browseren starter
//! VideoHunter.exe, som får ét link, lægger det i en mappe og lukker igen. Der åbnes ingen port, og
//! kun vores egen udvidelse har lov. Et link bliver kun søgt på, aldrig hentet af sig selv.
//!
//! Er knappen sat til automatisk, sender udvidelsen selv de videoer, man ser. De tages kun imod,
//! når vinduet er åbent, og de henter det ikke frem.

use crate::engine::is_link;
use crate::renew::own_exe;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

/// Navnet fra før programmet kom til at hedde VideoHunter. Ingen ser det, og en knap, der allerede
/// sidder i browseren, spørger efter netop det.
const HOST: &str = "com.videohenter.app";
/// Følger af "key" i manifest.json.
const EXTENSION: &str = "eeddepklbbnfdbchnoeflidjgmpcklgi";
const BROWSERS: [&str; 2] = [r"HKCU\Software\Google\Chrome\NativeMessagingHosts", r"HKCU\Software\Microsoft\Edge\NativeMessagingHosts"];
const FILES: [(&str, &[u8]); 7] = [
    ("manifest.json", include_bytes!("../extension/manifest.json")),
    ("background.js", include_bytes!("../extension/background.js")),
    ("watch.js", include_bytes!("../extension/watch.js")),
    ("icon16.png", include_bytes!("../extension/icon16.png")),
    ("icon32.png", include_bytes!("../extension/icon32.png")),
    ("icon48.png", include_bytes!("../extension/icon48.png")),
    ("icon128.png", include_bytes!("../extension/icon128.png")),
];

/// Hvor programmet gemmer sine egne ting. Tests får deres egen mappe.
pub fn home() -> PathBuf {
    root().join("VideoHunter")
}

/// Mappen fra dengang, programmet hed Videohenter.
fn old_home() -> PathBuf {
    root().join("Videohenter")
}

fn root() -> PathBuf {
    if cfg!(test) { std::env::var_os("VH_OUT").map(PathBuf::from).unwrap_or(std::env::temp_dir()).with_extension("data") } else { PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()) }
}

/// Tager indstillinger og historik med fra det gamle navn. Er knappen sat op, bliver dens filer
/// liggende, for browseren husker mappen.
pub fn move_in() {
    let (old, new) = (old_home(), home());
    if !old.is_dir() || fs::create_dir_all(&new).is_err() {
        return;
    }
    for name in ["settings.json", "history.jsonl"] {
        if !new.join(name).exists() {
            let _ = fs::rename(old.join(name), new.join(name));
        }
    }
    let _ = fs::remove_file(old.join("open.lock"));
    let _ = fs::remove_dir(old.join("inbox"));
    let _ = fs::remove_dir(&old); // kun når den er tom
}

// ------------------------------------------------------------------ links til det åbne vindue

/// Holdes åben af det vindue, der tager imod links.
pub fn claim() -> Option<File> {
    fs::create_dir_all(home()).ok()?;
    OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(home().join("open.lock")).ok()
}

/// Et link fra browseren. `auto`: udvidelsen sendte det selv, fordi videoen blev set.
#[derive(Clone, Debug, PartialEq)]
pub struct Sent {
    pub url: String,
    pub auto: bool,
}

/// Lægger et link til vinduet. Giver, om der er et vindue åbent til at tage det.
pub fn deliver(link: &str, auto: bool) -> std::io::Result<bool> {
    let dir = home().join("inbox");
    fs::create_dir_all(&dir)?;
    let name = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let part = dir.join(format!("{name}-{}.part", std::process::id()));
    fs::write(&part, link)?;
    fs::rename(&part, part.with_extension(if auto { "auto" } else { "link" }))?;
    Ok(claim().is_none())
}

/// Ligger der et link, som vinduet ikke har taget endnu?
pub fn waiting() -> bool {
    fs::read_dir(home().join("inbox")).is_ok_and(|d| d.flatten().any(|e| e.path().extension().is_some_and(|x| x == "link")))
}

/// De links, der er kommet siden sidst, ældste først.
pub fn collect() -> Vec<Sent> {
    let mut files: Vec<PathBuf> = fs::read_dir(home().join("inbox")).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "link" || x == "auto")).collect();
    files.sort();
    let mut links = Vec::new();
    for f in files {
        // Et gammelt link skal ikke dukke op dagen efter.
        let fresh = fs::metadata(&f).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_none_or(|a| a < Duration::from_secs(120));
        let text = fs::read_to_string(&f).unwrap_or_default();
        if fs::remove_file(&f).is_ok() && fresh && is_link(text.trim()) {
            links.push(Sent { url: text.trim().to_string(), auto: f.extension().is_some_and(|x| x == "auto") });
        }
    }
    links
}

// ------------------------------------------------------------------ svar til browseren

/// Er programmet startet af vores udvidelse?
pub fn from_browser() -> bool {
    std::env::args().nth(1).is_some_and(|a| a.trim_end_matches('/') == format!("chrome-extension://{EXTENSION}"))
}

/// Tager imod ét link fra udvidelsen, og åbner vinduet, hvis det ikke er åbent.
pub fn host() {
    let auto = automatic();
    let message = message(&mut std::io::stdin());
    if let Some(m) = &message {
        mark_old(m["version"].as_str().map(String::from) != on_disk());
    }
    let ok = message.as_ref().and_then(sent).is_some_and(|m| match m {
        // En video, man bare ser, må ikke åbne programmet.
        Sent { url, auto: true } => auto && claim().is_none() && deliver(&url, true).is_ok(),
        Sent { url, auto: false } => match deliver(&url, false) {
            Ok(true) => true,
            Ok(false) => open_window(),
            Err(_) => false,
        },
    });
    let answer = serde_json::json!({"ok": ok, "auto": auto, "extension": on_disk()}).to_string();
    let mut out = std::io::stdout();
    let _ = out.write_all(&(answer.len() as u32).to_le_bytes()).and_then(|_| out.write_all(answer.as_bytes())).and_then(|_| out.flush());
}

/// Er knappen sat til automatisk i indstillingerne?
fn automatic() -> bool {
    let v: Option<serde_json::Value> = fs::read(home().join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
    v.is_some_and(|v| v["button_auto"] == true)
}

/// Udgaven af de filer, der ligger klar. Er den nyere end browserens, henter udvidelsen selv den nye.
fn on_disk() -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(&fs::read(folder().join("manifest.json")).ok()?).ok()?;
    v["version"].as_str().map(String::from)
}

/// Browseren bliver ved med at køre de gamle filer, til udvidelsen bliver genindlæst.
fn mark_old(old: bool) {
    let mark = home().join("extension.old");
    let _ = if old { fs::write(mark, "") } else { fs::remove_file(mark) };
}

/// Kører browseren en gammel udgave af udvidelsen?
pub fn is_old() -> bool {
    is_set_up() && home().join("extension.old").is_file()
}

fn message(from: &mut impl Read) -> Option<serde_json::Value> {
    let mut len = [0; 4];
    from.read_exact(&mut len).ok()?;
    let len = u32::from_le_bytes(len) as usize;
    if len > 65536 {
        return None;
    }
    let mut data = vec![0; len];
    from.read_exact(&mut data).ok()?;
    serde_json::from_slice(&data).ok()
}

fn sent(v: &serde_json::Value) -> Option<Sent> {
    let url = v["url"].as_str().map(str::trim).filter(|u| is_link(u))?.to_string();
    Some(Sent { url, auto: v["auto"] == true })
}

fn open_window() -> bool {
    let exe = own_exe();
    // Browseren lukker ellers det, den har startet, sammen med os.
    const BREAKAWAY: u32 = 0x0100_0000;
    [BREAKAWAY, 0].iter().any(|flags| Command::new(&exe).creation_flags(*flags).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().is_ok())
}

// ------------------------------------------------------------------ opsætning

/// Hvor knappens filer ligger: i den gamle mappe, hvis den blev sat op under det gamle navn.
fn button_home() -> PathBuf {
    if old_home().join("browser-host.json").is_file() { old_home() } else { home() }
}
pub fn folder() -> PathBuf {
    button_home().join("browser extension")
}
fn host_file() -> PathBuf {
    button_home().join("browser-host.json")
}
pub fn is_set_up() -> bool {
    host_file().is_file()
}

fn write_files(exe: &Path) -> std::io::Result<()> {
    fs::create_dir_all(folder())?;
    for (name, data) in FILES {
        fs::write(folder().join(name), data)?;
    }
    let v = serde_json::json!({"name": HOST, "description": "VideoHunter", "path": exe, "type": "stdio", "allowed_origins": [format!("chrome-extension://{EXTENSION}/")]});
    fs::write(host_file(), format!("{v:#}"))
}

fn reg(args: &[&str]) -> bool {
    const NO_WINDOW: u32 = 0x0800_0000;
    Command::new("reg").args(args).creation_flags(NO_WINDOW).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

/// Skriver udvidelsens filer og fortæller Chrome og Edge, hvor VideoHunter ligger.
pub fn set_up() -> Result<(), String> {
    write_files(&own_exe()).map_err(|e| format!("The files could not be written: {e}"))?;
    let file = host_file().display().to_string();
    if BROWSERS.iter().all(|b| reg(&["add", &format!(r"{b}\{HOST}"), "/ve", "/t", "REG_SZ", "/d", &file, "/f"])) {
        Ok(())
    } else {
        let _ = fs::remove_file(host_file());
        Err("Windows did not allow the browser button to be set up.".into())
    }
}

pub fn remove() {
    for b in BROWSERS {
        reg(&["delete", &format!(r"{b}\{HOST}"), "/f"]);
    }
    mark_old(false);
    let folder = folder();
    let _ = fs::remove_file(host_file());
    let _ = fs::remove_dir_all(folder);
}

/// Exe-filen kan være flyttet eller opdateret, siden knappen blev sat op.
pub fn refresh() {
    if is_set_up() {
        // De første udgaver kan ikke selv hente de nye filer.
        if on_disk().is_some_and(|v| ["1.0", "1.1", "1.2"].contains(&v.as_str())) {
            mark_old(true);
        }
        let _ = write_files(&own_exe());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kun_links_kommer_igennem() {
        let pack = |t: &str| [(t.len() as u32).to_le_bytes().to_vec(), t.as_bytes().to_vec()].concat();
        let read = |t: &str| message(&mut pack(t).as_slice()).as_ref().and_then(sent);
        assert_eq!(read(r#"{"url":" https://a.example/æ?x=1 "}"#), Some(Sent { url: "https://a.example/æ?x=1".into(), auto: false }));
        assert!(read(r#"{"url":"https://a.example/1","auto":true}"#).unwrap().auto);
        for bad in [r#"{"url":"file:///C:/x"}"#, r#"{"url":"--exec calc"}"#, r#"{"url":7}"#, "x", ""] {
            assert_eq!(read(bad), None, "{bad}");
        }
        assert_eq!(message(&mut [255, 255, 255, 255, 1].as_slice()), None);
    }

    #[test]
    #[ignore]
    fn net_links_gaar_til_det_aabne_vindue() {
        assert!(!deliver("https://a.example/1", false).unwrap(), "intet vindue er åbent");
        let window = claim().unwrap();
        assert!(deliver("https://a.example/2", true).unwrap() && deliver("ikke et link", false).unwrap());
        assert!(waiting());
        assert_eq!(collect(), [("https://a.example/1", false), ("https://a.example/2", true)].map(|(u, auto)| Sent { url: u.into(), auto }));
        assert!(collect().is_empty() && !waiting());
        drop(window);
        assert!(claim().is_some());
    }

    #[test]
    #[ignore]
    fn net_gammel_udvidelse_bliver_opdaget() {
        fs::create_dir_all(home()).unwrap();
        write_files(Path::new("x.exe")).unwrap();
        let _ = fs::remove_file(home().join("extension.old"));
        refresh();
        assert!(!is_old() && on_disk().is_some(), "den er allerede ny");
        fs::write(folder().join("manifest.json"), r#"{"version":"1.1"}"#).unwrap();
        refresh();
        assert!(is_old() && on_disk().as_deref() != Some("1.1"));
        mark_old(false);
        assert!(!is_old());
        let _ = fs::remove_file(host_file());
        let _ = fs::remove_dir_all(folder());
    }

    #[test]
    #[ignore]
    fn net_gammelt_navn_flytter_med() {
        let (old, new) = (old_home(), home());
        let clean = || [&old, &new].map(|d| fs::remove_dir_all(d).is_ok());
        let read = |d: &Path, n: &str| fs::read_to_string(d.join(n)).ok();
        for button in [false, true] {
            clean();
            fs::create_dir_all(old.join("inbox")).unwrap();
            for (name, text) in [("settings.json", "gammel"), ("history.jsonl", "film"), ("open.lock", "")] {
                fs::write(old.join(name), text).unwrap();
            }
            if button {
                fs::write(old.join("browser-host.json"), "{}").unwrap();
            }
            move_in();
            assert_eq!((read(&new, "settings.json").as_deref(), read(&new, "history.jsonl").as_deref()), (Some("gammel"), Some("film")));
            assert_eq!((old.exists(), is_set_up()), (button, button));
            assert!(folder().starts_with(if button { &old } else { &new }));
        }
        // Det nye vinder, hvis begge findes, og intet bliver slettet.
        fs::write(old.join("settings.json"), "ældre").unwrap();
        move_in();
        assert_eq!((read(&new, "settings.json").as_deref(), read(&old, "settings.json").as_deref()), (Some("gammel"), Some("ældre")));
        clean();
    }

    #[test]
    fn udvidelsens_id_passer() {
        // Id'et kommer fra manifestets nøgle; her tjekkes kun, at filerne hører sammen.
        let v: serde_json::Value = serde_json::from_slice(FILES[0].1).unwrap();
        assert!(v["key"].as_str().unwrap().len() > 300 && EXTENSION.len() == 32);
        assert!(std::str::from_utf8(FILES[1].1).unwrap().contains(HOST));
    }
}
