//! Finder og henter videoer med yt-dlp. ffmpeg samler billede og lyd og laver de små billeder.

use crate::sniff::{self, Cookie, Watch};
use serde_json::Value;
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const NO_WINDOW: u32 = 0x0800_0000;
pub const THUMB: (usize, usize) = (160, 90);

/// (nøgle, tekst på knappen, argumenter til yt-dlp). "res:1080" er "højst 1080p". Ved samme
/// opløsning foretrækkes H.264/AAC, som kan afspilles overalt.
pub const QUALITIES: [(&str, &str, &[&str]); 10] = [
    ("best", "Best", &["-S", "res,vcodec:h264,acodec:aac", "--merge-output-format", "mp4/mkv"]),
    ("2160", "4K", &["-S", "res:2160,vcodec:h264,acodec:aac", "--merge-output-format", "mp4/mkv"]),
    ("1440", "1440p", &["-S", "res:1440,vcodec:h264,acodec:aac", "--merge-output-format", "mp4/mkv"]),
    ("1080", "1080p", &["-S", "res:1080,vcodec:h264,acodec:aac", "--merge-output-format", "mp4/mkv"]),
    ("720", "720p", &["-S", "res:720,vcodec:h264,acodec:aac", "--merge-output-format", "mp4/mkv"]),
    ("480", "480p", &["-S", "res:480,vcodec:h264,acodec:aac", "--merge-output-format", "mp4/mkv"]),
    ("360", "360p", &["-S", "res:360,vcodec:h264,acodec:aac", "--merge-output-format", "mp4/mkv"]),
    ("mp3", "MP3", &["-f", "ba/b", "-x", "--audio-format", "mp3", "--audio-quality", "0"]),
    ("m4a", "M4A", &["-f", "ba[ext=m4a]/ba/b", "-x", "--audio-format", "m4a", "--audio-quality", "0"]),
    ("wav", "WAV", &["-f", "ba/b", "-x", "--audio-format", "wav"]),
];

pub fn quality(key: &str) -> &'static (&'static str, &'static str, &'static [&'static str]) {
    QUALITIES.iter().find(|q| q.0 == key).unwrap_or(&QUALITIES[3])
}

pub fn is_audio(key: &str) -> bool {
    matches!(key, "mp3" | "m4a" | "wav")
}

/// Slutningen af filnavnet. Hver lydtype har sin egen: ellers ville yt-dlp genbruge en fil, der
/// allerede er hentet, lave den om til den nye type og derefter slette den. Video får sin faktiske
/// højde med, så 360p og 4K af samme video kan ligge side om side.
pub fn name_end(key: &str) -> &'static str {
    match key {
        "mp3" => " audio",
        "m4a" => " audio (m4a)",
        "wav" => " audio (wav)",
        _ => "%(height& {}p|)s",
    }
}

// ------------------------------------------------------------------ værktøjer

/// Finder et program på PATH, eller der hvor winget lægger det.
pub fn tool(name: &str, winget: &str) -> Option<PathBuf> {
    let exe = format!("{name}.exe");
    let path = std::env::var_os("PATH").unwrap_or_default();
    if let Some(p) = std::env::split_paths(&path).map(|d| d.join(&exe)).find(|p| p.is_file()) {
        return Some(p);
    }
    let packages = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Microsoft\WinGet\Packages");
    for dir in std::fs::read_dir(packages).ok()?.flatten() {
        if !dir.file_name().to_string_lossy().starts_with(winget) {
            continue;
        }
        let root = dir.path();
        let below = std::fs::read_dir(&root).into_iter().flatten().flatten().map(|d| d.path().join("bin").join(&exe));
        if let Some(p) = std::iter::once(root.join(&exe)).chain(below).find(|p| p.is_file()) {
            return Some(p);
        }
    }
    None
}

pub fn ytdlp() -> Option<PathBuf> {
    tool("yt-dlp", "yt-dlp.yt-dlp")
}
pub fn ffmpeg() -> Option<PathBuf> {
    tool("ffmpeg", "Gyan.FFmpeg")
}

fn command(exe: &Path) -> Command {
    let mut c = Command::new(exe);
    c.creation_flags(NO_WINDOW).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    c
}

pub fn version(exe: &Path) -> Option<String> {
    let out = command(exe).arg("--version").output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|v| !v.is_empty())
}

/// Opdaterer yt-dlp på samme måde, som det blev installeret. Giver en besked til brugeren.
pub fn update() -> Result<String, String> {
    let exe = ytdlp().ok_or("yt-dlp is missing.")?;
    let before = version(&exe);
    let winget = exe.to_string_lossy().to_lowercase().contains(r"\winget\");
    let out = if winget {
        command(Path::new("winget"))
            .args(["upgrade", "--id", "yt-dlp.yt-dlp", "-e", "--source", "winget", "--silent", "--disable-interactivity", "--accept-source-agreements", "--accept-package-agreements"])
            .output()
    } else {
        command(&exe).arg("-U").output()
    };
    let out = out.map_err(|e| format!("The update could not be started: {e}"))?;
    // winget kan lægge den nye et andet sted.
    let after = ytdlp().and_then(|e| version(&e));
    updated(before, after, out.status.code(), &String::from_utf8_lossy(&out.stdout))
}

fn updated(before: Option<String>, after: Option<String>, code: Option<i32>, text: &str) -> Result<String, String> {
    const NOTHING_NEWER: i32 = 0x8A15_002Bu32 as i32;
    match after {
        Some(v) if before.as_ref() != Some(&v) => Ok(format!("yt-dlp was updated to {v}.")),
        Some(v) if matches!(code, Some(0 | NOTHING_NEWER)) => Ok(format!("You already have the newest version ({v}).")),
        _ => {
            let last = text.lines().map(str::trim).rfind(|l| l.len() > 3).unwrap_or("no explanation was given");
            Err(format!("The update failed: {}", last.chars().take(160).collect::<String>()))
        }
    }
}

/// Alle links i en tekst, hver kun én gang.
pub fn links_in(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let words = text.split(|c: char| c.is_whitespace() || "<>\"".contains(c)).map(|w| w.trim_matches([',', ';']));
    words.filter(|w| is_link(w) && seen.insert(w.to_string())).map(String::from).collect()
}

pub fn is_link(s: &str) -> bool {
    let low = s.to_lowercase();
    let rest = low.strip_prefix("https://").or(low.strip_prefix("http://"));
    rest.is_some_and(|r| !r.is_empty()) && !s.contains(char::is_whitespace)
}

// ------------------------------------------------------------------ stop

/// Kan stoppe de programmer, der er i gang, fra en anden tråd.
#[derive(Clone, Default)]
pub struct Stop(Arc<Mutex<(bool, Vec<u32>)>>);

/// Stopper også dem, programmet selv har startet (f.eks. ffmpeg fra yt-dlp).
pub fn kill(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(NO_WINDOW)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

impl Stop {
    pub fn stopped(&self) -> bool {
        self.0.lock().unwrap().0
    }
    pub fn stop(&self) {
        let mut s = self.0.lock().unwrap();
        s.0 = true;
        s.1.drain(..).for_each(kill);
    }
    /// Starter programmet, medmindre der allerede er trykket stop.
    pub fn spawn(&self, c: &mut Command) -> Result<Option<Child>, String> {
        let mut s = self.0.lock().unwrap();
        if s.0 {
            return Ok(None);
        }
        let child = c.spawn().map_err(|e| format!("{} could not be started: {e}", Path::new(c.get_program()).file_stem().unwrap_or_default().display()))?;
        s.1.push(child.id());
        Ok(Some(child))
    }
    /// Programmet er færdigt, og dets nummer må ikke bruges igen.
    pub fn ended(&self, pid: u32) {
        self.0.lock().unwrap().1.retain(|p| *p != pid);
    }
}

// ------------------------------------------------------------------ find videoerne på en side

#[derive(Clone, Debug)]
pub struct Target {
    pub url: String,
    /// Nummeret på siden, når videoen ikke har sin egen adresse.
    pub item: Option<usize>,
    /// Det, siden skal have med, når videoen er fundet i browseren.
    pub via: Option<Arc<Via>>,
}

impl PartialEq for Target {
    fn eq(&self, o: &Self) -> bool {
        self.url == o.url && self.item == o.item
    }
}

impl Target {
    pub fn new(url: impl Into<String>, item: Option<usize>) -> Self {
        Self { url: url.into(), item, via: None }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Via {
    headers: Vec<(String, String)>,
    cookies: Vec<Cookie>,
    /// Filens navn, når videoens egen adresse ikke siger noget ("master.m3u8").
    name: Option<String>,
}

/// Cookies til yt-dlp. Filen findes kun, mens yt-dlp kører.
struct CookieFile(PathBuf);

impl CookieFile {
    fn new(cookies: &[Cookie]) -> Option<Self> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        if cookies.is_empty() {
            return None;
        }
        let mut t = String::from("# Netscape HTTP Cookie File\n");
        let yes = |b: bool| if b { "TRUE" } else { "FALSE" };
        for c in cookies {
            if ![&c.domain, &c.path, &c.name, &c.value].iter().any(|v| v.contains(char::is_control)) {
                t += &format!("{}\t{}\t{}\t{}\t{}\t{}\t{}\n", c.domain, yes(c.domain.starts_with('.')), c.path, yes(c.secure), c.expires, c.name, c.value);
            }
        }
        let file = sniff::temp().join(format!("cookies-{}-{}.txt", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(file.parent()?).ok()?;
        std::fs::write(&file, t).ok()?;
        Some(Self(file))
    }
}

impl Drop for CookieFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Giver yt-dlp det med, som browseren sendte.
fn add_via(c: &mut Command, via: Option<&Via>) -> Option<CookieFile> {
    let via = via?;
    for (k, v) in &via.headers {
        c.args(["--add-headers", &format!("{k}:{}", v.replace(['\r', '\n'], ""))]);
    }
    let file = CookieFile::new(&via.cookies)?;
    c.arg("--cookies").arg(&file.0);
    Some(file)
}

#[derive(Clone, Debug)]
pub struct Found {
    pub title: String,
    pub duration: Option<f64>,
    pub height: Option<u64>,
    pub thumb: Option<String>,
    /// Til preview. Mangler i spillelister, hvor hver video først skal slås op.
    pub stream: Option<Stream>,
    pub target: Target,
}

pub struct Lookup {
    pub videos: Vec<Found>,
    /// Så mange gengangere blev sorteret fra.
    pub duplicates: usize,
}

/// Kører et program færdigt og giver det, det skrev (stdout, stderr). `Ok(None)`: stoppet.
fn run(c: &mut Command, stop: &Stop) -> Result<Option<(Vec<u8>, String)>, String> {
    let Some(mut child) = stop.spawn(c)? else { return Ok(None) };
    let mut stderr = child.stderr.take().unwrap();
    let errors = thread::spawn(move || {
        let mut b = Vec::new();
        let _ = stderr.read_to_end(&mut b);
        String::from_utf8_lossy(&b).into_owned()
    });
    let mut out = Vec::new();
    let _ = child.stdout.take().unwrap().read_to_end(&mut out);
    let _ = child.wait();
    stop.ended(child.id());
    let errors = errors.join().unwrap_or_default();
    Ok((!stop.stopped()).then_some((out, errors)))
}

type Entry = (Found, Vec<String>);

/// Spørger yt-dlp, hvad der er på en adresse. `Ok(None)`: stoppet.
fn ask(url: &str, via: Option<&Via>, stop: &Stop) -> Result<Option<Vec<Entry>>, String> {
    let exe = ytdlp().ok_or("yt-dlp is missing. See Settings.")?;
    let mut c = command(&exe);
    c.args(["--ignore-config", "--no-playlist", "--flat-playlist", "--encoding", "utf-8", "--color", "never", "--socket-timeout", "15", "-J"]);
    let _cookies = add_via(&mut c, via);
    let Some((json, errors)) = run(c.args(["--", url]), stop)? else { return Ok(None) };
    let found = serde_json::from_slice::<Value>(&json).ok().filter(Value::is_object).map(|v| entries(&v, url));
    match found {
        Some(f) if !f.is_empty() => Ok(Some(f)),
        _ => Err(errors),
    }
}

/// Finder videoerne på en side: først med yt-dlp, og ellers ved at åbne siden i en usynlig browser.
/// `Ok(None)`: stoppet af brugeren.
pub fn lookup(url: &str, stop: &Stop, watch: &Watch) -> Result<Option<Lookup>, String> {
    watch.say("Looking for videos…");
    let errors = match ask(url, None, stop) {
        Ok(found) => return Ok(found.map(unique)),
        Err(e) if e.starts_with("yt-dlp") => return Err(e),
        Err(e) => e,
    };
    // Her kan en browser ikke gøre en forskel.
    let low = errors.to_lowercase();
    let hopeless = ["drm", "getaddrinfo", "connection refused", "http error 404", "video unavailable", "private video", "in your country"];
    if hopeless.iter().any(|h| low.contains(h)) || sniff::browser().is_none() {
        return Err(explain(&errors));
    }
    match browse(url, stop, watch, false) {
        // Fejlen fra yt-dlp siger mest, når den er kendt, f.eks. at siden kræver login.
        Err(e) if e == NOTHING => Err(known(&errors).unwrap_or(NOTHING).into()),
        r => r,
    }
}

pub const NOTHING: &str = "No video was found on that page.";

/// Åbner siden i browseren og slår det op, som den afspiller. `show`: i et synligt vindue.
pub fn browse(url: &str, stop: &Stop, watch: &Watch, show: bool) -> Result<Option<Lookup>, String> {
    watch.say("Opening the page in a hidden browser. This can take up to half a minute…");
    let Some(page) = sniff::visit(url, stop, watch, show)? else { return Ok(None) };
    watch.say("Checking the videos…");
    let referer = ("Referer".to_string(), page.url.clone());
    let mut tries: Vec<(String, Via, bool)> = Vec::new();
    if show {
        // Er brugeren logget ind nu, kan yt-dlp måske selv læse siden.
        tries.push((page.url.clone(), Via { cookies: page.cookies.clone(), ..Default::default() }, false));
    }
    for m in &page.media {
        let mut headers = m.headers.clone();
        if !headers.iter().any(|h| h.0.eq_ignore_ascii_case("referer")) {
            headers.push(referer.clone());
        }
        tries.push((m.url.clone(), Via { headers, cookies: page.cookies.clone(), name: None }, true));
    }
    tries.extend(page.embeds.iter().map(|u| (u.clone(), Via { headers: vec![referer.clone()], ..Default::default() }, false)));

    let answers: Vec<Mutex<Option<Result<Option<Vec<Entry>>, String>>>> = tries.iter().map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    thread::scope(|s| {
        for _ in 0..tries.len().min(3) {
            s.spawn(|| {
                while let Some((url, via, _)) = tries.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let i = tries.iter().position(|t| std::ptr::eq(&t.0, url)).unwrap();
                    *answers[i].lock().unwrap() = Some(ask(url, Some(via), stop));
                }
            });
        }
    });
    if stop.stopped() {
        return Ok(None);
    }
    let (mut found, mut errors) = (Vec::new(), String::new());
    for ((_, via, direct), a) in tries.into_iter().zip(answers) {
        match a.into_inner().unwrap() {
            Some(Ok(Some(entries))) => found.extend(entries.into_iter().map(|e| (e, via.clone(), direct))),
            Some(Err(e)) if direct || errors.is_empty() => errors = e,
            _ => {}
        }
    }
    let mut seen = HashSet::new();
    found.retain(|((_, keys), _, _)| fresh(&mut seen, keys));
    let title = if page.title.is_empty() { "Video".to_string() } else { page.title.clone() };
    let many = found.iter().filter(|f| f.2).count() > 1;
    let mut n = 0;
    let videos: Vec<Found> = found.into_iter().map(|((mut f, _), mut via, direct)| {
        if direct {
            n += 1;
            f.title = if many { format!("{title} ({n})") } else { title.clone() };
            via.name = Some(file_name(&f.title, &f.target.url));
        }
        if let Some(s) = &mut f.stream {
            s.cookies = cookie_lines(&via.cookies, &s.url);
        }
        f.target.via = Some(Arc::new(via));
        f
    }).collect();
    if videos.is_empty() {
        return Err(known(&errors).unwrap_or(NOTHING).into());
    }
    Ok(Some(Lookup { videos, duplicates: 0 }))
}

/// Sidens titel og et kort mærke for videoens adresse, så to sider med samme titel får hver sin fil.
fn file_name(title: &str, url: &str) -> String {
    let bare = url.split(['?', '#']).next().unwrap_or(url);
    let mark = bare.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    let clean: String = title.chars().map(|c| if c.is_control() || r#"\/:*?"<>|"#.contains(c) { '_' } else { c }).take(120).collect();
    format!("{} [{mark:08x}]", clean.trim().trim_end_matches('.'))
}

/// De cookies, der hører til adressen, sådan som ffmpeg vil have dem.
fn cookie_lines(cookies: &[Cookie], url: &str) -> String {
    let host = url.split("://").nth(1).unwrap_or("").split(['/', '?', ':']).next().unwrap_or("").to_lowercase();
    let mine = |c: &&Cookie| {
        let d = c.domain.trim_start_matches('.').to_lowercase();
        (host == d || c.domain.starts_with('.') && host.ends_with(&format!(".{d}"))) && !c.value.contains([';', '\r', '\n']) && !c.name.contains([';', '\r', '\n'])
    };
    cookies.iter().filter(mine).take(40).map(|c| format!("{}={}; path={}; domain={};\r\n", c.name, c.value, c.path, c.domain)).collect()
}

#[cfg(test)]
pub fn parse(root: &Value, page: &str) -> Lookup {
    unique(entries(root, page))
}

fn entries(root: &Value, page: &str) -> Vec<Entry> {
    let mut all = Vec::new();
    if root["_type"] == "playlist" {
        collect(root, page, true, &mut all);
    } else {
        all.push(found(root, Target::new(page, None)));
    }
    all
}

/// Nogle sider angiver den samme fil flere gange. Kun den første er ny.
fn fresh(seen: &mut HashSet<String>, keys: &[String]) -> bool {
    let new = keys.is_empty() || !keys.iter().any(|k| seen.contains(k));
    seen.extend(keys.iter().cloned());
    new
}

fn unique(mut all: Vec<Entry>) -> Lookup {
    let before = all.len();
    let mut seen = HashSet::new();
    all.retain(|(_, keys)| fresh(&mut seen, keys));
    Lookup { duplicates: before - all.len(), videos: all.into_iter().map(|(f, _)| f).collect() }
}

fn collect(list: &Value, page: &str, top: bool, out: &mut Vec<Entry>) {
    for (i, e) in list["entries"].as_array().into_iter().flatten().enumerate() {
        if !e.is_object() {
            continue;
        }
        if e["_type"] == "playlist" {
            collect(e, page, false, out);
            continue;
        }
        let own = |k: &str| e[k].as_str().filter(|u| is_link(u)).map(String::from);
        let is_ref = e["_type"].as_str().is_some_and(|t| t.starts_with("url"));
        let target = match own("url").filter(|_| is_ref) {
            Some(url) => Target::new(url, None),
            None if top => Target::new(page, Some(e["playlist_index"].as_u64().map_or(i + 1, |n| n as usize))),
            None => match own("webpage_url") {
                Some(url) => Target::new(url, None),
                None => continue,
            },
        };
        out.push(found(e, target));
    }
}

/// Videoen og de adresser, dens filer ligger på (til at finde gengangere).
fn found(e: &Value, target: Target) -> Entry {
    let formats = e["formats"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut keys: Vec<String> = formats.iter().chain([e]).filter_map(|f| f["url"].as_str()).map(media_key).collect();
    keys.sort();
    keys.dedup();
    let thumb = e["thumbnail"]
        .as_str()
        .or_else(|| e["thumbnails"].as_array().and_then(|t| t.last()).and_then(|t| t["url"].as_str()))
        .filter(|u| is_link(u))
        .map(String::from);
    let f = Found {
        title: e["title"].as_str().or(e["id"].as_str()).unwrap_or("Video").to_string(),
        duration: e["duration"].as_f64(),
        height: formats.iter().filter_map(|f| f["height"].as_u64()).max(),
        thumb,
        stream: stream_of(e),
        target,
    };
    (f, keys)
}

/// Adressen uden det, der skifter fra gang til gang. "?..." fjernes kun, når stien er selve
/// videofilen: i f.eks. /afspil.php?id=7 er det netop den del, der skelner videoerne.
fn media_key(url: &str) -> String {
    let bare = url.split(['?', '#']).next().unwrap_or(url);
    let low = bare.to_lowercase();
    let file = [".mp4", ".m4v", ".webm", ".mkv", ".mov", ".flv", ".mp3", ".m4a"].iter().any(|x| low.ends_with(x));
    if file { bare.into() } else { url.into() }
}

/// Sidens eget billede af videoen, eller ellers et øjebliksbillede fra selve videoen.
pub fn picture(f: &Found, page: &str) -> Option<Vec<u8>> {
    f.thumb.as_deref().and_then(|u| thumbnail(u, page)).or_else(|| {
        let s = f.stream.as_ref()?;
        still(s, "3").or_else(|| still(s, "0"))
    })
}

/// Hvor lang den video, siden faktisk giver, er. Betalingssider oplyser tit hele længden, men
/// udleverer kun en kort smagsprøve. Kun et svar, når der er tydelig forskel.
pub fn shorter(f: &Found) -> Option<f64> {
    let (claimed, s) = (f.duration?, f.stream.as_ref()?);
    let mut c = command(&ffmpeg()?);
    c.arg("-hide_banner");
    s.open(&mut c, "0");
    let out = c.args(["-t", "0", "-f", "null", "-"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stderr);
    let real = text.lines().find_map(|l| seconds(l.trim().strip_prefix("Duration: ")?.split(',').next()?))?;
    (real > 0.0 && real < claimed * 0.8 && claimed - real > 5.0).then_some(real)
}

fn still(s: &Stream, at: &str) -> Option<Vec<u8>> {
    let (w, h) = THUMB;
    let mut c = command(&ffmpeg()?);
    c.args(["-v", "error"]);
    s.open(&mut c, at);
    c.args(["-frames:v", "1", "-an", "-sn", "-vf", &format!("scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h}")]);
    let out = c.args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"]).output().ok()?;
    (out.stdout.len() == w * h * 4).then_some(out.stdout)
}

/// Et lille billede som rå RGBA (THUMB stort). ffmpeg kan læse både jpg, png og webp.
pub fn thumbnail(url: &str, page: &str) -> Option<Vec<u8>> {
    let (w, h) = THUMB;
    let clean = |s: &str| s.replace(['\r', '\n'], "");
    let out = command(&ffmpeg()?)
        .args(["-v", "error", "-protocol_whitelist", "http,https,httpproxy,tcp,tls", "-rw_timeout", "10000000"])
        .args(["-user_agent", "Mozilla/5.0", "-referer", &clean(page), "-i", &clean(url), "-frames:v", "1"])
        .args(["-vf", &format!("scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h}")])
        .args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"])
        .output()
        .ok()?;
    (out.stdout.len() == w * h * 4).then_some(out.stdout)
}

// ------------------------------------------------------------------ preview

pub const VIEW: (usize, usize) = (640, 360);
const VIEW_FPS: f64 = 24.0;

/// En adresse, som ffmpeg kan afspille direkte, og det, siden skal have med i forespørgslen.
#[derive(Clone, Debug)]
pub struct Stream {
    url: String,
    headers: Vec<(String, String)>,
    cookies: String,
}

impl Stream {
    /// Lader ffmpeg åbne videoen `at` sekunder inde.
    fn open(&self, c: &mut Command, at: &str) {
        let clean = |s: &str| s.replace(['\r', '\n'], "");
        let headers: String = self.headers.iter().map(|(k, v)| format!("{}: {}\r\n", clean(k), clean(v))).collect();
        c.args(["-protocol_whitelist", "http,https,httpproxy,tcp,tls,crypto", "-rw_timeout", "15000000"]);
        if !headers.is_empty() {
            c.args(["-headers", &headers]);
        }
        if !self.cookies.is_empty() {
            c.args(["-cookies", &self.cookies]);
        }
        c.args(["-ss", at, "-i", &clean(&self.url)]);
    }
}

/// Vælger det format, der er tættest på 480p: skarpt nok til et preview og hurtigt at hente.
fn stream_of(e: &Value) -> Option<Stream> {
    let formats = e["formats"].as_array().map(Vec::as_slice).unwrap_or_default();
    let all = if formats.is_empty() { std::slice::from_ref(e) } else { formats };
    let link = |f: &Value, k: &str| f[k].as_str().filter(|u| is_link(u)).map(String::from);
    let (f, url) = all
        .iter()
        .filter(|f| f["vcodec"] != "none" && f["ext"] != "mhtml" && !f["_type"].as_str().is_some_and(|t| t.starts_with("url")))
        .filter_map(|f| {
            // DASH ligger i mange små stykker; dér er det oversigten (manifestet), der kan afspilles.
            let pieces = f["protocol"].as_str().is_some_and(|p| p.contains("dash"));
            Some((f, link(f, if pieces { "manifest_url" } else { "url" })?))
        })
        .min_by_key(|(f, _)| {
            let plain = f["protocol"].as_str().is_none_or(|p| p.starts_with("http") && !p.contains("dash"));
            // Ukendt højde kommer sidst: det kan være et lydspor, som yt-dlp ikke kender.
            f["height"].as_i64().map_or(100_000, |h| (h - 480).abs() * 2) + i64::from(!plain)
        })?;
    let headers = f["http_headers"].as_object().or(e["http_headers"].as_object());
    let headers = headers.into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect();
    Some(Stream { url, headers, cookies: String::new() })
}

/// Slår en enkelt video op for at finde ud af, hvor den kan afspilles. `Ok(None)`: stoppet.
pub fn resolve(target: &Target, stop: &Stop) -> Result<Option<Stream>, String> {
    let exe = ytdlp().ok_or("yt-dlp is missing. See Settings.")?;
    let mut c = command(&exe);
    c.args(["--ignore-config", "--no-playlist", "--encoding", "utf-8", "--color", "never", "-J"]);
    if let Some(n) = target.item {
        c.args(["--playlist-items", &n.to_string()]);
    }
    let via = target.via.as_deref();
    let _cookies = add_via(&mut c, via);
    let Some((json, errors)) = run(c.args(["--", &target.url]), stop)? else { return Ok(None) };
    let v: Value = serde_json::from_slice(&json).unwrap_or_default();
    let e = if v["_type"] == "playlist" { &v["entries"][0] } else { &v };
    match stream_of(e) {
        Some(mut s) => {
            s.cookies = via.map_or(String::new(), |v| cookie_lines(&v.cookies, &s.url));
            Ok(Some(s))
        }
        None if errors.contains("ERROR:") => Err(explain(&errors)),
        None => Err("This video can’t be previewed, but you may still be able to download it.".into()),
    }
}

pub enum View {
    /// Et billede (VIEW stort, RGBA) og hvor i videoen det er, i sekunder.
    Frame(Vec<u8>, f64),
    Length(f64),
}

/// Afspiller videoen uden lyd fra `start` sekunder i normal fart. Vender tilbage, når den er slut
/// eller bliver stoppet. ffmpeg venter af sig selv, når der ikke læses, så pause er bare at vente.
pub fn play(s: &Stream, start: f64, stop: &Stop, paused: &AtomicBool, on: impl Fn(View) + Sync) -> Result<(), String> {
    let (w, h) = VIEW;
    let mut c = command(&ffmpeg().ok_or("ffmpeg is missing. See Settings.")?);
    c.args(["-hide_banner", "-nostats"]);
    s.open(&mut c, &format!("{start:.2}"));
    c.args(["-an", "-sn", "-vf"])
        .arg(format!("scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,fps={VIEW_FPS}"))
        .args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"]);
    let Some(mut child) = stop.spawn(&mut c)? else { return Ok(()) };
    let mut out = child.stdout.take().unwrap();
    let err = BufReader::new(child.stderr.take().unwrap());
    let mut frames = 0u32;
    let refused = thread::scope(|scope| {
        let on = &on;
        let log = scope.spawn(move || {
            let mut refused = false;
            for line in err.split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line);
                if let Some(d) = line.trim().strip_prefix("Duration: ").and_then(|d| seconds(d.split(',').next()?)) {
                    on(View::Length(d));
                }
                refused |= line.contains("403 Forbidden") || line.contains("401 Unauthorized");
            }
            refused
        });
        let mut begun = Instant::now();
        loop {
            let mut frame = vec![0; w * h * 4];
            if out.read_exact(&mut frame).is_err() {
                break;
            }
            if frames == 0 {
                begun = Instant::now();
            }
            let due = Duration::from_secs_f64(f64::from(frames) / VIEW_FPS);
            loop {
                if stop.stopped() {
                    break;
                }
                if paused.load(Ordering::Relaxed) && frames > 0 {
                    thread::sleep(Duration::from_millis(30));
                    begun = Instant::now().checked_sub(due).unwrap_or(begun);
                } else if let Some(wait) = due.checked_sub(begun.elapsed()).filter(|w| !w.is_zero()) {
                    thread::sleep(wait.min(Duration::from_millis(50)));
                } else {
                    break;
                }
            }
            if stop.stopped() {
                break;
            }
            // Er nettet bagud, så fortsæt herfra i stedet for at spole hurtigt frem.
            if begun.elapsed() > due + Duration::from_millis(400) {
                begun = Instant::now().checked_sub(due).unwrap_or(begun);
            }
            on(View::Frame(frame, start + f64::from(frames) / VIEW_FPS));
            frames += 1;
        }
        drop(out);
        let _ = child.wait();
        log.join().unwrap_or(false)
    });
    stop.ended(child.id());
    match frames {
        0 if stop.stopped() => Ok(()),
        0 if refused => Err("The site doesn’t allow a preview, but you may still be able to download the video.".into()),
        // Spolet helt til slutningen: der er ikke flere billeder, men det er ikke en fejl.
        0 if start > 0.0 => Ok(()),
        0 => Err("This video can’t be previewed, but you may still be able to download it.".into()),
        _ => Ok(()),
    }
}

/// "00:01:11.26" i sekunder
fn seconds(s: &str) -> Option<f64> {
    s.trim().split(':').try_fold(0.0, |sum, p| Some(sum * 60.0 + p.parse::<f64>().ok()?))
}

// ------------------------------------------------------------------ hent en video

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Waiting,
    Working,
    /// `existed`: filen lå der allerede og blev ikke hentet igen.
    Done { file: PathBuf, existed: bool },
    Failed(String),
    Stopped,
}

#[derive(Clone, Debug)]
pub struct Progress {
    pub state: State,
    /// "{}" er der, hvor procenten skal stå. Vinduet sætter den ind, så den følger bjælken.
    pub text: String,
    pub part: f32,
}

/// Hvordan en video skal hentes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Want {
    pub quality: String,
    /// Kun stykket fra og til, i sekunder. Uden slutning: resten af videoen.
    pub clip: Option<(f64, Option<f64>)>,
    /// Nøglen fra SUBTITLES.
    pub subs: String,
}

impl Want {
    /// Slutningen af filnavnet. To ønsker med samme slutning giver samme fil.
    pub fn end(&self) -> String {
        let t = |s: f64| format!("{}m{:04.1}s", s as u64 / 60, s % 60.0);
        let clip = self.clip.map(|(a, b)| format!(" ({}-{})", t(a), b.map_or("end".into(), t)));
        format!("{}{}", name_end(quality(&self.quality).0), clip.unwrap_or_default())
    }
}

/// (nøgle, tekst, sprog til yt-dlp). Kun "da" og "en" må være automatiske: ellers følger alle
/// YouTubes maskinoversættelser med.
pub const SUBTITLES: [(&str, &str, &str); 5] = [
    ("off", "Off", ""),
    ("da", "Danish", "da,da-DK"),
    ("en", "English", "en,en-US,en-GB"),
    ("both", "Danish + English", "da,da-DK,en,en-US,en-GB"),
    ("all", "All", "all,-live_chat"),
];

pub fn download_args(target: &Target, folder: &Path, want: &Want) -> Vec<String> {
    let q = quality(&want.quality);
    let suffix = want.end();
    let mut a: Vec<String> = [
        "--ignore-config", "--no-playlist", "--windows-filenames", "--encoding", "utf-8", "--color", "never",
        "--no-quiet", "--progress", "--newline", "--progress-template",
        "download:@P|%(info.format_id)s|%(progress._percent_str)s|%(progress.speed)s|%(progress.eta)s",
        "--print", "before_dl:@N|%(requested_formats.:.format_id)j",
        "--print", "after_move:@F|%(filepath)s",
    ]
    .map(String::from)
    .to_vec();
    a.push("-P".into());
    a.push(folder.display().to_string());
    // Halve filer ligger i en midlertidig mappe, så der kun dukker færdige videoer op.
    a.push("-P".into());
    a.push(format!("temp:{}", std::env::temp_dir().join("VideoHunter").display()));
    a.push("-o".into());
    // Et kendt navn sættes direkte ind; "%" skal så stå dobbelt.
    let name = target.via.as_ref().and_then(|v| v.name.as_ref()).map(|n| n.replace('%', "%%"));
    a.push(format!("{}{suffix}.%(ext)s", name.as_deref().unwrap_or("%(title).150B [%(id).40B]")));
    if let Some(f) = ffmpeg() {
        a.extend(["--ffmpeg-location".into(), f.display().to_string()]);
    }
    if let Some(n) = target.item {
        a.extend(["--playlist-items".into(), n.to_string()]);
    }
    a.extend(q.2.iter().map(|s| s.to_string()));
    if let Some((from, to)) = want.clip {
        let to = to.map_or("inf".into(), |t| format!("{t:.1}"));
        a.extend(["--download-sections".into(), format!("*{from:.1}-{to}"), "--force-keyframes-at-cuts".into()]);
    }
    let langs = SUBTITLES.iter().find(|x| x.0 == want.subs).map_or("", |x| x.2);
    if !langs.is_empty() && !is_audio(q.0) {
        // -i: mangler der en undertekst, skal videoen hentes alligevel.
        // no-keep-subs: kun inde i videoen, ikke også som løse filer.
        a.extend(["-i", "--write-subs", "--embed-subs", "--compat-options", "no-keep-subs", "--sub-langs", langs].map(String::from));
        if want.subs != "all" {
            a.push("--write-auto-subs".into());
        }
    }
    // "--" sikrer, at linket aldrig kan tolkes som en indstilling.
    a.extend(["--".into(), target.url.clone()]);
    a
}

/// Henter en video. `report` kaldes, hver gang der er nyt. Returnerer slutresultatet.
pub fn download(target: &Target, folder: &Path, want: &Want, stop: &Stop, mut report: impl FnMut(String, f32)) -> State {
    let Some(exe) = ytdlp() else { return State::Failed("yt-dlp is missing. See Settings.".into()) };
    if let Err(e) = std::fs::create_dir_all(folder) {
        return State::Failed(format!("The folder can’t be used: {e}"));
    }
    let mut c = command(&exe);
    let _cookies = add_via(&mut c, target.via.as_deref());
    let mut child = match stop.spawn(c.args(download_args(target, folder, want))) {
        Ok(Some(c)) => c,
        Ok(None) => return State::Stopped,
        Err(e) => return State::Failed(e),
    };
    let mut stderr = child.stderr.take().unwrap();
    let errors = thread::spawn(move || {
        let mut b = Vec::new();
        let _ = stderr.read_to_end(&mut b);
        String::from_utf8_lossy(&b).into_owned()
    });

    if want.clip.is_some() {
        report("Cutting the clip…".into(), 0.0); // ffmpeg fortæller ikke, hvor langt den er
    }
    let (mut file, mut already) = (None, Vec::new());
    let mut meter = Meter::default();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut buf = Vec::new();
    while { buf.clear(); out.read_until(b'\n', &mut buf).unwrap_or(0) > 0 } {
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim();
        if let Some(p) = line.strip_prefix("@P|") {
            if let Some((text, part)) = meter.line(p, Instant::now()) {
                report(text, part);
            }
        } else if let Some(n) = line.strip_prefix("@N|") {
            meter.parts = serde_json::from_str::<Vec<Value>>(n).map_or(1, |v| v.len().max(1));
        } else if let Some(f) = line.strip_prefix("@F|") {
            file = Some(PathBuf::from(f));
        } else if line.ends_with("has already been downloaded") {
            already.push(line.to_string());
        }
    }
    let ok = child.wait().is_ok_and(|s| s.success());
    stop.ended(child.id());
    let errors = errors.join().unwrap_or_default();
    match file {
        _ if stop.stopped() => State::Stopped,
        Some(file) if ok => {
            let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let existed = already.iter().any(|l| l.contains(&name));
            State::Done { file, existed }
        }
        _ => State::Failed(explain(&errors)),
    }
}

/// Samler billede og lyd, som hentes hver for sig, til én bjælke, der kun går fremad.
struct Meter {
    parts: usize,
    seen: Vec<String>,
    best: f32,
    /// Hastighederne fra de seneste sekunder, i bytes.
    speeds: Vec<(Instant, f64)>,
    /// Sekunder tilbage, da teksten sidst blev skrevet.
    left: Option<f64>,
    text: String,
    written: Option<Instant>,
}

impl Default for Meter {
    fn default() -> Self {
        Self { parts: 1, seen: Vec::new(), best: 0.0, speeds: Vec::new(), left: None, text: String::new(), written: None }
    }
}

impl Meter {
    /// "format|procent|bytes i sekundet|sekunder tilbage"
    fn line(&mut self, s: &str, now: Instant) -> Option<(String, f32)> {
        let f: Vec<&str> = s.split('|').map(str::trim).collect();
        let [id, percent, speed, eta] = f[..] else { return None };
        let p = percent.trim_end_matches('%').parse::<f32>().ok()? / 100.0;
        if !self.seen.iter().any(|x| x == id) {
            self.seen.push(id.into());
            self.left = None; // lyden har sin egen resttid
        }
        // Billedet fylder langt det meste, så det får 90 % af bjælken.
        let total = match (self.parts, self.seen.len()) {
            (0 | 1, _) => p,
            (_, 1) => p * 0.9,
            _ => 0.9 + p * 0.1,
        };
        self.best = self.best.max(total.clamp(0.0, 1.0));
        if self.best >= 0.999 {
            return Some(("Finishing the file…".into(), 1.0));
        }
        let number = |v: &str| v.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0);
        if let Some(v) = number(speed) {
            self.speeds.push((now, v));
        }
        self.speeds.retain(|s| now.duration_since(s.0).as_secs_f64() <= 3.0);
        // De allerførste tal er vilde gæt, så det første sekund viser kun procenten.
        if self.written.is_none() {
            (self.written, self.text) = (Some(now), "{}%".into());
        }
        // Tallene skal kunne læses, så de skifter kun én gang i sekundet.
        let since = self.written.map_or(0.0, |w| now.duration_since(w).as_secs_f64());
        if since >= 1.0 {
            self.written = Some(now);
            // Tæl roligt ned, så længe det passer nogenlunde.
            self.left = match (number(eta), self.left.map(|l| (l - since).max(0.0))) {
                (Some(new), Some(old)) if (new - old).abs() <= (old * 0.15).max(2.0) => Some(old),
                (new, old) => new.or(old),
            };
            self.text = "{}%".into();
            // Den midterste, for enkelte udsving må ikke kunne ses.
            let mut sorted: Vec<f64> = self.speeds.iter().map(|s| s.1).collect();
            sorted.sort_by(f64::total_cmp);
            if let Some(&v) = sorted.get(sorted.len() / 2) {
                self.text.push_str(&format!("  ·  {}", speed_text(v)));
            }
            if let Some(l) = self.left {
                self.text.push_str(&format!("  ·  {} left", crate::length_text(l)));
            }
        }
        Some((self.text.clone(), self.best))
    }
}

fn speed_text(bytes: f64) -> String {
    match bytes {
        b if b >= 9.95e6 => format!("{:.0} MB/s", b / 1e6),
        b if b >= 1e6 => format!("{:.1} MB/s", b / 1e6),
        b => format!("{:.0} KB/s", b / 1e3),
    }
}

// ------------------------------------------------------------------ fejl, man kan forstå

const ERRORS: [(&str, &str); 16] = [
    ("drm", "This video is copy-protected (DRM) and can’t be downloaded."),
    ("unsupported url", NOTHING),
    ("no video formats", NOTHING),
    ("private video", "This video is private."),
    ("sign in", "This site requires you to log in."),
    ("log in", "This site requires you to log in."),
    ("login required", "This site requires you to log in."),
    ("in your country", "This video isn’t available in your country."),
    ("video unavailable", "This video no longer exists."),
    ("no space left", "There isn’t enough space on the disk."),
    ("permission denied", "VideoHunter isn’t allowed to save in the chosen folder."),
    ("getaddrinfo", "No connection. Check the link and your internet."),
    ("connection refused", "The site isn’t responding. Check the link."),
    ("timed out", "The site took too long to answer. Try again."),
    ("http error 404", "The page doesn’t exist (404). Check the link."),
    ("http error 403", "The site refused the download (403). Try again, or update yt-dlp."),
];

fn last_error(text: &str) -> &str {
    text.lines().rev().find(|l| l.starts_with("ERROR:")).unwrap_or("")
}

/// Forklaringen på en fejl, vi kender.
fn known(text: &str) -> Option<&'static str> {
    let low = last_error(text).to_lowercase();
    ERRORS.iter().find(|(needle, _)| low.contains(needle)).map(|e| e.1)
}

pub fn explain(text: &str) -> String {
    match (known(text), last_error(text).trim_start_matches("ERROR:").trim()) {
        (Some(k), _) => k.into(),
        (_, "") => "The video could not be downloaded.".into(),
        (_, l) => format!("The video could not be downloaded: {}", l.chars().take(160).collect::<String>()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(n: u32, file: &str) -> Value {
        json!({"id": format!("a-{n}"), "title": format!("Album ({n})"), "playlist_index": n,
               "formats": [{"format_id": "HD", "height": 720, "url": format!("https://v.example/{file}?t={n}")}]})
    }

    #[test]
    fn gengangere_sorteres_fra() {
        let v = json!({"_type": "playlist", "entries": [entry(1, "a.mp4"), entry(2, "a.mp4"), entry(3, "b.mp4"), entry(4, "b.mp4")]});
        let l = parse(&v, "https://x.example/a");
        assert_eq!(l.duplicates, 2);
        assert_eq!(l.videos.iter().map(|f| f.target.item).collect::<Vec<_>>(), [Some(1), Some(3)]);
    }

    #[test]
    fn forskellige_videoer_beholdes() {
        let e = |id: u32| json!({"id": "x", "title": "t", "formats": [{"url": format!("https://v.example/afspil.php?id={id}")}]});
        let l = parse(&json!({"_type": "playlist", "entries": [e(1), null, e(2)]}), "https://x.example/a");
        assert_eq!((l.videos.len(), l.duplicates), (2, 0));
        assert_eq!(l.videos[1].target.item, Some(3));
    }

    #[test]
    fn spilleliste_bruger_egne_adresser() {
        let e = |u: &str| json!({"_type": "url", "title": u, "url": u});
        let l = parse(&json!({"_type": "playlist", "entries": [e("https://y.example/1"), e("https://y.example/2")]}), "https://y.example/liste");
        assert_eq!(l.videos[1].target, Target::new("https://y.example/2", None));
    }

    #[test]
    fn bjaelken_gaar_kun_fremad() {
        let mut m = Meter { parts: 2, ..Default::default() };
        let steps = ["v|50%|1048576.5|3", "v|100%|NA|NA", "a|0%|None|NA", "a|100%|NA|NA"];
        let p: Vec<f32> = steps.iter().map(|s| m.line(s, Instant::now()).unwrap().1).collect();
        assert!(p.windows(2).all(|w| w[0] <= w[1]) && p[3] == 1.0 && p[2] < 1.0, "{p:?}");
    }

    #[test]
    fn tallene_er_rolige() {
        let (mut m, t) = (Meter::default(), Instant::now());
        let mut at = |ms: u64, s: &str| m.line(s, t + Duration::from_millis(ms)).unwrap().0;
        assert_eq!(at(0, "v|0.1%|900000000|1"), "{}%"); // det første tal er altid helt skævt
        for ms in (100..1000).step_by(100) {
            assert_eq!(at(ms, "v|1%|67000000|76"), "{}%");
        }
        assert_eq!(at(1000, "v|2%|67000000|76"), "{}%  ·  67 MB/s  ·  1:16 left");
        // Et ryk ændrer ikke teksten, og resttiden tæller roligt videre.
        assert_eq!(at(1300, "v|3%|20000000|200"), "{}%  ·  67 MB/s  ·  1:16 left");
        assert_eq!(at(2000, "v|4%|67000000|80"), "{}%  ·  67 MB/s  ·  1:15 left");
        // Går det virkelig langsommere, retter begge tal sig hurtigt.
        for ms in (2100..4200).step_by(100) {
            at(ms, "v|5%|2000000|900");
        }
        assert_eq!(at(5200, "v|6%|2000000|898"), "{}%  ·  2.0 MB/s  ·  14:58 left");
        assert_eq!(Meter::default().line("v|1%|NA|None", t).unwrap().0, "{}%");
        assert_eq!([950.0, 1.54e6, 9.96e6].map(speed_text), ["1 KB/s", "1.5 MB/s", "10 MB/s"]);
    }

    #[test]
    fn mange_links_i_en_tekst() {
        let t = "se https://a.dk/1, og\r\n<https://b.dk/2?x=1,2>\thttps://a.dk/1 ftp://c.dk";
        assert_eq!(links_in(t), ["https://a.dk/1", "https://b.dk/2?x=1,2"]);
    }

    #[test]
    fn klip_og_undertekster() {
        let w = Want { quality: "720".into(), clip: Some((65.0, Some(90.5))), subs: "both".into() };
        assert!(w.end().ends_with(" (1m05.0s-1m30.5s)"));
        let a = download_args(&Target::new("https://a.dk", None), Path::new("x"), &w);
        assert!(a.contains(&"*65.0-90.5".to_string()) && a.contains(&"--embed-subs".to_string()));
        let a = download_args(&Target::new("https://a.dk", None), Path::new("x"), &Want { quality: "mp3".into(), clip: Some((5.0, None)), subs: "da".into() });
        assert!(a.contains(&"*5.0-inf".to_string()) && !a.contains(&"--embed-subs".to_string()));
    }

    #[test]
    fn besked_efter_opdatering() {
        let v = |s: &str| Some(s.to_string());
        assert!(updated(v("1"), v("2"), Some(0), "").unwrap().contains("updated to 2"));
        assert!(updated(v("1"), v("1"), Some(-1978335189), "").unwrap().contains("already"));
        assert!(updated(v("1"), v("1"), Some(5), "a\nNo network\n").unwrap_err().contains("No network"));
    }

    fn probe(file: &Path, what: &str) -> String {
        let exe = ffmpeg().unwrap().with_file_name("ffprobe.exe");
        String::from_utf8(command(&exe).args(["-v", "error", "-show_entries", what, "-of", "csv=p=0"]).arg(file).output().unwrap().stdout).unwrap()
    }

    #[test]
    #[ignore]
    fn net_smagsproeve_opdages() {
        let (base, _) = site("");
        let mut v = lookup(&format!("{base}/a.mp4"), &Stop::default(), &Watch::default()).unwrap().unwrap().videos.remove(0);
        for (claimed, want) in [(None, None), (Some(8.0), None), (Some(9.5), None), (Some(2509.0), Some(8.0))] {
            v.duration = claimed;
            assert_eq!(shorter(&v).map(f64::round), want, "{claimed:?}");
        }
    }

    #[test]
    #[ignore]
    fn net_klip() {
        let (base, out) = site("klip");
        for (page, q, clip, len) in [("a.mp4", "1080", (2.0, Some(5.0)), 3.0), ("b.mp4", "1080", (10.0, None), 4.0), ("dash.mpd", "480", (1.0, Some(3.5)), 2.5), ("a.mp4", "mp3", (1.0, Some(3.0)), 2.0)] {
            let t = Target::new(format!("{base}/{page}"), None);
            let w = Want { quality: q.into(), clip: Some(clip), ..Default::default() };
            let s = download(&t, &out, &w, &Stop::default(), |_, _| {});
            let State::Done { file, .. } = s else { panic!("{page}: {s:?}") };
            let d: f64 = probe(&file, "format=duration").trim().parse().unwrap();
            assert!((d - len).abs() < 0.35, "{page}: {d} s, ventede {len}");
        }
        assert_eq!(count(&out), 4);
    }

    #[test]
    #[ignore]
    fn net_undertekster() {
        let (base, out) = site("tekst");
        let t = Target::new(format!("{base}/tekst.m3u8"), None);
        for (subs, want) in [("off", 0), ("da", 1), ("all", 2)] {
            let out = out.join(subs);
            let w = Want { quality: "1080".into(), subs: subs.into(), ..Default::default() };
            let s = download(&t, &out, &w, &Stop::default(), |_, _| {});
            let State::Done { file, .. } = s else { panic!("{subs}: {s:?}") };
            assert_eq!(probe(&file, "stream=codec_type").matches("subtitle").count(), want, "{subs}");
            assert_eq!(count(&out), 1, "ingen løse tekstfiler");
        }
    }

    #[test]
    fn links() {
        assert!(is_link("https://a.dk/x") && !is_link("--exec calc") && !is_link("https://") && !is_link("https://a b"));
    }

    #[test]
    fn preview_vaelger_et_let_format() {
        let f = |h: u32, v: &str| json!({"url": format!("https://v.example/{h}{v}"), "height": h, "vcodec": v, "protocol": "https"});
        let v = json!({"formats": [f(144, "avc1"), f(480, "none"), f(360, "avc1"), f(2160, "vp9"), json!({"url": "https://v.example/ukendt-lyd", "protocol": "https"})], "http_headers": {"Referer": "https://x.example/"}});
        let s = stream_of(&v).unwrap();
        assert_eq!((s.url.as_str(), s.headers.len()), ("https://v.example/360avc1", 1));
        assert!(stream_of(&json!({"_type": "url", "url": "https://y.example/1"})).is_none());
        assert_eq!(seconds("00:01:11.26"), Some(71.26));
    }

    #[test]
    #[ignore]
    fn net_preview_spoler_og_pauser() {
        let (base, _) = site("preview");
        let stop = Stop::default();
        let video = lookup(&format!("{base}/album.html"), &stop, &Watch::default()).unwrap().unwrap().videos.remove(0);
        assert!(video.stream.is_some());
        let s = resolve(&video.target, &stop).unwrap().unwrap(); // samme vej som i en spilleliste
        let run = |start: f64, stop: &Stop, paused: bool| {
            let (seen, len) = (Mutex::new(Vec::new()), Mutex::new(0.0));
            let r = play(&s, start, stop, &AtomicBool::new(paused), |v| match v {
                View::Frame(f, t) => seen.lock().unwrap().push((t, f.iter().any(|b| *b > 60 && *b < 255))),
                View::Length(l) => *len.lock().unwrap() = l,
            });
            (r, seen.into_inner().unwrap(), len.into_inner().unwrap())
        };
        let begun = Instant::now();
        let (r, seen, len) = run(6.0, &stop, false);
        let took = begun.elapsed().as_secs_f64();
        assert!(r.is_ok() && (len - 8.0).abs() < 0.3, "{r:?} {len}");
        assert!((40..=52).contains(&seen.len()) && took > 1.7, "{} billeder på {took} s", seen.len());
        assert!(seen[0].0 == 6.0 && seen.windows(2).all(|w| w[0].0 < w[1].0) && seen.iter().all(|s| s.1));

        let s2 = Stop::default();
        let s3 = s2.clone();
        thread::spawn(move || { thread::sleep(Duration::from_secs(2)); s3.stop() });
        let (r, seen, _) = run(0.0, &s2, true);
        assert!(r.is_ok() && seen.len() == 1, "pause viser kun det første billede: {}", seen.len());

        let gone = Stream { url: format!("{base}/findesikke.mp4"), headers: vec![], cookies: String::new() };
        assert!(play(&gone, 0.0, &Stop::default(), &AtomicBool::new(false), |_| {}).is_err());
    }

    // Resten kræver en lokal testside: VH_TEST=http://127.0.0.1:port VH_OUT=mappe
    fn site(name: &str) -> (String, PathBuf) {
        (std::env::var("VH_TEST").unwrap(), PathBuf::from(std::env::var("VH_OUT").unwrap()).join(format!("æøå {name}")))
    }
    fn count(d: &Path) -> usize {
        std::fs::read_dir(d).map_or(0, |d| d.count())
    }
    fn want(q: &str) -> Want {
        Want { quality: q.into(), ..Default::default() }
    }
    fn get(t: &Target, out: &Path, q: &str) -> State {
        download(t, out, &want(q), &Stop::default(), |_, _| {})
    }

    #[test]
    #[ignore]
    fn net_album_uden_dubletter() {
        let (base, out) = site("album");
        let album = lookup(&format!("{base}/album.html"), &Stop::default(), &Watch::default()).unwrap().unwrap();
        println!("album: {} videoer, {} gengangere", album.videos.len(), album.duplicates);
        assert_eq!((album.videos.len(), album.duplicates), (2, 2));
        for v in &album.videos {
            assert!(matches!(get(&v.target, &out, "1080"), State::Done { existed: false, .. }));
        }
        assert_eq!(count(&out), 2);
        let again = get(&album.videos[0].target, &out, "1080");
        assert!(matches!(again, State::Done { existed: true, .. }), "{again:?}");
        assert_eq!(count(&out), 2);
    }

    #[test]
    #[ignore]
    fn net_mp3_sletter_ikke_videoen() {
        let (base, out) = site("lyd");
        let t = Target::new(format!("{base}/lyd.mp4"), None);
        for (n, q) in ["1080", "m4a", "mp3", "wav", "m4a"].into_iter().enumerate() {
            let State::Done { file, existed } = get(&t, &out, q) else { panic!("{q}") };
            assert_eq!(existed, n == 4, "{q}");
            assert!(!is_audio(q) || file.extension().unwrap() == q);
        }
        assert_eq!(count(&out), 4); // ingen af dem har slettet en anden
    }

    #[test]
    #[ignore]
    fn net_billede_og_lyd_samles() {
        let (base, out) = site("dash");
        let v = lookup(&format!("{base}/dash.mpd"), &Stop::default(), &Watch::default()).unwrap().unwrap().videos.remove(0);
        let mut last = 0.0;
        let s = download(&v.target, &out, &want("480"), &Stop::default(), |_, p| {
            assert!(p >= last);
            last = p;
        });
        assert!(matches!(s, State::Done { existed: false, .. }) && last == 1.0, "{s:?} {last}");
        assert_eq!(count(&out), 1); // ingen løse billed- eller lydfiler
    }

    #[test]
    #[ignore]
    fn net_to_kvaliteter_af_samme_video() {
        let (base, out) = site("kvalitet");
        let t = Target::new(format!("{base}/dash.mpd"), None);
        // Siden har 360p og 720p. 4K og "Best" giver så 720p, og den hentes kun én gang.
        for (q, end, was) in [("360", "360p", false), ("2160", "720p", false), ("best", "720p", true), ("1440", "720p", true)] {
            let State::Done { file, existed } = get(&t, &out, q) else { panic!("{q}") };
            assert!(file.file_stem().unwrap().to_string_lossy().ends_with(end) && existed == was, "{q}: {file:?} {existed}");
        }
        assert_eq!(count(&out), 2);
    }

    #[test]
    #[ignore]
    fn net_fejl_og_billede() {
        let (base, _) = site("fejl");
        for (p, text) in [("tom.html", "No video was found"), ("findesikke", "404")] {
            let e = lookup(&format!("{base}/{p}"), &Stop::default(), &Watch::default()).err().unwrap();
            assert!(e.contains(text), "{e}");
        }
        assert_eq!(thumbnail(&format!("{base}/billede.jpg"), &base).map(|b| b.len()), Some(160 * 90 * 4));
    }

    /// Videoen må kun være til at finde i browseren, og serveren kræver både cookie og Referer.
    fn hard(page: &str, out: &str, show: bool) -> Lookup {
        let (base, out) = site(out);
        let (stop, watch) = (Stop::default(), Arc::new(Watch::default()));
        let l = if show {
            let w = watch.clone();
            thread::spawn(move || {
                let t = Instant::now();
                while w.found.load(Ordering::Relaxed) == 0 && t.elapsed().as_secs() < 25 {
                    thread::sleep(Duration::from_millis(100));
                }
                w.finish.store(true, Ordering::Relaxed);
            });
            browse(&format!("{base}/{page}"), &stop, &watch, true)
        } else {
            lookup(&format!("{base}/{page}"), &stop, &watch)
        };
        let l = l.unwrap().unwrap();
        println!("{page}: {:?}", l.videos.iter().map(|v| (&v.title, v.height, &v.target.url)).collect::<Vec<_>>());
        for v in &l.videos {
            let s = v.stream.as_ref().expect("preview");
            let n = AtomicUsize::new(0);
            let done = Stop::default();
            let r = play(s, 0.0, &done, &AtomicBool::new(false), |v| if let View::Frame(..) = v && n.fetch_add(1, Ordering::Relaxed) == 5 { let d = done.clone(); thread::spawn(move || d.stop()); });
            assert!(r.is_ok() && n.load(Ordering::Relaxed) > 5, "preview: {r:?}");
            assert_eq!(picture(v, &base).map(|b| b.len()), Some(160 * 90 * 4));
            let State::Done { file, existed: false } = get(&v.target, &out, "720") else { panic!("{:?}", get(&v.target, &out, "720")) };
            assert!(file.metadata().unwrap().len() > 20_000);
            assert!(matches!(get(&v.target, &out, "720"), State::Done { existed: true, .. }));
        }
        assert_eq!(count(&out), l.videos.len());
        l
    }

    #[test]
    #[ignore]
    fn net_browser_script_og_klik() {
        let l = hard("klik.html", "klik", false);
        assert_eq!(l.videos.len(), 1, "varianterne må ikke stå for sig selv");
        assert_eq!((l.videos[0].title.as_str(), l.videos[0].height), ("50% klik: på/af", Some(720)));
    }

    #[test]
    #[ignore]
    fn net_browser_flere_videoer() {
        let l = hard("script.html", "script", false);
        assert_eq!(l.videos.iter().map(|v| v.title.as_str()).collect::<Vec<_>>(), ["Script (1)", "Script (2)"]);
    }

    #[test]
    #[ignore]
    fn net_browser_ramme_fra_anden_side() {
        assert_eq!(hard("ramme.html", "ramme", false).videos.len(), 1);
    }

    #[test]
    #[ignore]
    fn net_browser_synligt_vindue() {
        assert_eq!(hard("script.html", "synlig", true).videos.len(), 2);
    }

    #[test]
    #[ignore]
    fn net_browser_stop_rydder_op() {
        let (base, _) = site("");
        let (stop, t) = (Stop::default(), Instant::now());
        let s = stop.clone();
        thread::spawn(move || { thread::sleep(Duration::from_secs(4)); s.stop() });
        assert!(browse(&format!("{base}/tom.html"), &stop, &Watch::default(), false).unwrap().is_none());
        assert!(t.elapsed().as_secs() < 9);
    }

    /// VH_LINK="link link": viser, hvad der findes på rigtige sider. Henter intet.
    #[test]
    #[ignore]
    fn link_rigtige_sider() {
        for u in std::env::var("VH_LINK").unwrap_or_default().split_whitespace() {
            let t = Instant::now();
            match lookup(u, &Stop::default(), &Watch::default()) {
                Ok(l) => l.unwrap().videos.iter().for_each(|v| println!("{u} {:.0?}: {} {:?} {}", t.elapsed(), v.title, v.height, v.target.url)),
                Err(e) => println!("{u} {:.0?}: {e}", t.elapsed()),
            }
        }
    }

    #[test]
    #[ignore]
    fn net_stop() {
        let (base, out) = site("stop");
        let stop = Stop::default();
        let s2 = stop.clone();
        let mut asked = false;
        let t = Target::new(format!("{base}/slow.mp4"), None);
        let s = download(&t, &out, &want("1080"), &stop, |_, _| {
            if !std::mem::replace(&mut asked, true) {
                let s = s2.clone();
                thread::spawn(move || s.stop());
            }
        });
        assert!(asked);
        assert_eq!((s, count(&out)), (State::Stopped, 0));
    }
}
