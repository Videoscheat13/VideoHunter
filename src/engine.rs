//! Finder og henter videoer med yt-dlp. ffmpeg samler billede og lyd og laver de små billeder.

use crate::sniff::{self, Cookie, Watch};
use crate::sound;
use serde_json::Value;
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const NO_WINDOW: u32 = 0x0800_0000;
pub const THUMB: (usize, usize) = (160, 90);

/// (nøgle, tekst på knappen, argumenter til yt-dlp). "res:1080" er "højst 1080p". Ved samme
/// opløsning foretrækkes H.264/AAC, som kan afspilles overalt.
// channels:2: surround bliver lavere og utydeligere i almindelige højttalere og i MP3.
pub const QUALITIES: [(&str, &str, &[&str]); 10] = [
    ("best", "Best", &["-S", "res,vcodec:h264,channels:2,acodec:aac", "--merge-output-format", "mp4/mkv"]),
    ("2160", "4K", &["-S", "res:2160,vcodec:h264,channels:2,acodec:aac", "--merge-output-format", "mp4/mkv"]),
    ("1440", "1440p", &["-S", "res:1440,vcodec:h264,channels:2,acodec:aac", "--merge-output-format", "mp4/mkv"]),
    ("1080", "1080p", &["-S", "res:1080,vcodec:h264,channels:2,acodec:aac", "--merge-output-format", "mp4/mkv"]),
    ("720", "720p", &["-S", "res:720,vcodec:h264,channels:2,acodec:aac", "--merge-output-format", "mp4/mkv"]),
    ("480", "480p", &["-S", "res:480,vcodec:h264,channels:2,acodec:aac", "--merge-output-format", "mp4/mkv"]),
    ("360", "360p", &["-S", "res:360,vcodec:h264,channels:2,acodec:aac", "--merge-output-format", "mp4/mkv"]),
    ("mp3", "MP3", &["-f", "ba/b", "-S", "channels:2", "-x", "--audio-format", "mp3", "--audio-quality", "0"]),
    ("m4a", "M4A", &["-f", "ba[ext=m4a]/ba/b", "-S", "channels:2", "-x", "--audio-format", "m4a", "--audio-quality", "0"]),
    ("wav", "WAV", &["-f", "ba/b", "-S", "channels:2", "-x", "--audio-format", "wav"]),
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
    words.filter(|w| is_link(w)).map(whole_post).filter(|w| seen.insert(w.to_string())).map(String::from).collect()
}

fn on_x(link: &str) -> bool {
    ["x.com", "twitter.com", "mobile.x.com", "mobile.twitter.com"].contains(&host(link).to_lowercase().as_str())
}

/// Et opslag på X, som kan have videoer i kommentarerne.
pub fn has_comments(link: &str) -> bool {
    on_x(link) && sniff::post_id(link).is_some()
}

/// Et link til én video i et opslag på X ("…/status/123/video/2") bliver til linket til hele
/// opslaget, så alle videoerne kommer med.
fn whole_post(link: &str) -> &str {
    if !on_x(link) {
        return link;
    }
    let Some(id) = link.find("/status/").map(|i| i + "/status/".len()) else { return link };
    let end = link[id..].find(|c: char| !c.is_ascii_digit()).map_or(link.len(), |n| id + n);
    let one = ["/video/", "/photo/"].iter().any(|p| link[end..].starts_with(p));
    if one && end > id { &link[..end] } else { link }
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
/// `watch`: yt-dlp fortæller undervejs, hvad den laver. Det vises, og kun svaret (JSON) gives videre.
fn run(c: &mut Command, stop: &Stop, watch: Option<&Watch>) -> Result<Option<(Vec<u8>, String)>, String> {
    let Some(mut child) = stop.spawn(c)? else { return Ok(None) };
    let mut stderr = child.stderr.take().unwrap();
    let errors = thread::spawn(move || {
        let mut b = Vec::new();
        let _ = stderr.read_to_end(&mut b);
        String::from_utf8_lossy(&b).into_owned()
    });
    let mut out = Vec::new();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    if let Some(w) = watch {
        let (mut line, mut list) = (Vec::new(), String::new());
        while { line.clear(); stdout.read_until(b'\n', &mut line).unwrap_or(0) > 0 } {
            if line[0] == b'{' {
                out.extend_from_slice(&line);
            } else if let Some(t) = step(&String::from_utf8_lossy(&line), &mut list) {
                w.say(&t);
            }
        }
    } else {
        let _ = stdout.read_to_end(&mut out);
    }
    let _ = child.wait();
    stop.ended(child.id());
    let errors = errors.join().unwrap_or_default();
    Ok((!stop.stopped()).then_some((out, errors)))
}

/// En linje fra yt-dlp, sagt så man kan forstå den. `list` er navnet på den kanal eller spilleliste,
/// der læses. `None`: ikke noget, der er værd at vise.
fn step(line: &str, list: &mut String) -> Option<String> {
    let text = line.trim().strip_prefix('[')?.split_once("] ")?.1;
    if let Some(name) = text.strip_prefix("Downloading playlist: ") {
        *list = name.chars().take(45).collect();
        return Some(format!("Reading “{list}”…"));
    }
    let number = |after: &str| text.split_once(after)?.1.split(|c: char| !c.is_ascii_digit()).next()?.parse::<u64>().ok();
    if !list.is_empty() {
        if let Some(n) = number(" page ") {
            return Some(format!("Reading “{list}”  ·  page {n}"));
        }
        if let Some(n) = number(": Downloading ").filter(|_| text.contains(" items")) {
            return Some(format!("Found {n} videos in “{list}”. Making the list…"));
        }
        return None;
    }
    let low = text.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| low.contains(w));
    let say = if has(&["downloading webpage"]) {
        "Reading the page…"
    } else if has(&["extracting information"]) {
        "Looking for videos on the page…"
    } else if has(&["m3u8", "mpd"]) {
        "Checking which qualities there are…"
    } else if has(&["player", "js challenge", "json", "config"]) {
        "Getting the video’s details…"
    } else {
        return None;
    };
    Some(say.into())
}

pub fn host(url: &str) -> &str {
    let h = url.split('/').nth(2).unwrap_or(url);
    h.strip_prefix("www.").unwrap_or(h)
}

type Entry = (Found, Vec<String>);

/// Spørger yt-dlp, hvad der er på en adresse. `Ok(None)`: stoppet.
fn ask(url: &str, via: Option<&Via>, stop: &Stop, watch: Option<&Watch>) -> Result<Option<Vec<Entry>>, String> {
    let exe = ytdlp().ok_or("yt-dlp is missing. See Settings.")?;
    let mut c = command(&exe);
    c.args(["--ignore-config", "--no-playlist", "--flat-playlist", "--encoding", "utf-8", "--color", "never", "--socket-timeout", "15", "-J"]);
    if watch.is_some() {
        c.arg("--no-quiet");
    }
    let _cookies = add_via(&mut c, via);
    let Some((json, errors)) = run(c.args(["--", url]), stop, watch)? else { return Ok(None) };
    let found = serde_json::from_slice::<Value>(&json).ok().filter(Value::is_object).map(|v| entries(&v, url));
    match found {
        Some(f) if !f.is_empty() => Ok(Some(f)),
        _ => Err(errors),
    }
}

/// Finder videoerne på en side: først med yt-dlp, og ellers ved at åbne siden i en usynlig browser.
/// `Ok(None)`: stoppet af brugeren.
pub fn lookup(url: &str, stop: &Stop, watch: &Watch) -> Result<Option<Lookup>, String> {
    watch.say(&format!("Contacting {}…", host(url)));
    let errors = match ask(url, None, stop, Some(watch)) {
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

/// Et hurtigt opslag af en side, hvor brugeren så en video. Uden den skjulte browser: der må ikke
/// ske noget tungt i baggrunden, som ingen har bedt om.
pub fn glance(url: &str, stop: &Stop) -> Result<Option<Lookup>, String> {
    match ask(url, None, stop, None)?.map(unique) {
        // Så er det en hel kanal eller en forside, og ikke den video, der blev set.
        Some(l) if l.videos.len() > 10 => Err(NOTHING.into()),
        l => Ok(l),
    }
}

pub const NOTHING: &str = "No video was found on that page.";

/// Åbner siden i browseren og slår det op, som den afspiller. `show`: i et synligt vindue.
pub fn browse(url: &str, stop: &Stop, watch: &Watch, show: bool) -> Result<Option<Lookup>, String> {
    watch.say("No video in the page itself, so starting a hidden browser…");
    let Some(page) = sniff::visit(url, stop, watch, show)? else { return Ok(None) };
    let referer = ("Referer".to_string(), page.url.clone());
    let mut tries: Vec<(String, Via, bool)> = Vec::new();
    if show {
        // Er brugeren logget ind nu, kan yt-dlp måske selv læse siden.
        tries.push((page.url.clone(), Via { cookies: page.cookies.clone(), ..Default::default() }, false));
    }
    // På X har hvert svar sit eget link, og det giver bedre navne og kvaliteter end det, der afspilles.
    let main = sniff::post_id(&page.url).filter(|_| show);
    let posts = page.posts.iter().filter(|p| sniff::post_id(p) != main);
    let own = tries.len();
    tries.extend(posts.map(|p| (p.clone(), Via::default(), false)));
    let posts = own..tries.len();
    for m in page.media.iter().filter(|_| page.posts.is_empty()) {
        let mut headers = m.headers.clone();
        if !headers.iter().any(|h| h.0.eq_ignore_ascii_case("referer")) {
            headers.push(referer.clone());
        }
        tries.push((m.url.clone(), Via { headers, cookies: page.cookies.clone(), name: None }, true));
    }
    tries.extend(page.embeds.iter().map(|u| (u.clone(), Via { headers: vec![referer.clone()], ..Default::default() }, false)));

    type Answer = (Result<Option<Vec<Entry>>, String>, Option<Via>);
    let answers: Vec<Mutex<Option<Answer>>> = tries.iter().map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    thread::scope(|s| {
        for _ in 0..tries.len().min(3) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some((url, via, _)) = tries.get(i) else { break };
                    watch.say(&if tries.len() == 1 { "Checking the video…".into() } else { format!("Checking video {} of {}…", i + 1, tries.len()) });
                    let mut answer = (ask(url, Some(via), stop, None), None);
                    // Nogle svar kan kun ses af den, der er logget ind.
                    if answer.0.is_err() && posts.contains(&i) && !page.cookies.is_empty() && !stop.stopped() {
                        let mine = Via { cookies: page.cookies.clone(), ..Default::default() };
                        answer = (ask(url, Some(&mine), stop, None), Some(mine));
                    }
                    *answers[i].lock().unwrap() = Some(answer);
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
            Some((Ok(Some(entries)), used)) => {
                let via = used.unwrap_or(via);
                found.extend(entries.into_iter().map(|e| (e, via.clone(), direct)));
            }
            Some((Err(e), _)) if direct || errors.is_empty() => errors = e,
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
            s.add_cookies(&via.cookies);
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
        let s = f.stream.as_ref()?.views.first()?;
        still(s, "3").or_else(|| still(s, "0"))
    })
}

/// Hvor lang den video, siden faktisk giver, er. Betalingssider oplyser tit hele længden, men
/// udleverer kun en kort smagsprøve. Kun et svar, når der er tydelig forskel.
pub fn shorter(f: &Found) -> Option<f64> {
    let (claimed, s) = (f.duration?, f.stream.as_ref()?.views.first()?);
    let mut c = command(&ffmpeg()?);
    c.arg("-hide_banner");
    s.open(&mut c, "0");
    let out = c.args(["-t", "0", "-f", "null", "-"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stderr);
    let real = text.lines().find_map(|l| seconds(l.trim().strip_prefix("Duration: ")?.split(',').next()?))?;
    (real > 0.0 && real < claimed * 0.8 && claimed - real > 5.0).then_some(real)
}

fn still(s: &Feed, at: &str) -> Option<Vec<u8>> {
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
struct Feed {
    url: String,
    headers: Vec<(String, String)>,
    cookies: String,
    /// YouTube afviser nogle adresser, til reklametiden er gået (sekunder siden 1970).
    ready: f64,
}

/// Billedet og lyden til et preview, det bedste først. Resten er til, hvis siden siger nej.
#[derive(Clone, Debug)]
pub struct Stream {
    views: Vec<Feed>,
    sounds: Vec<Feed>,
}

fn unix() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

impl Feed {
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

    /// Venter, til siden vil udlevere videoen.
    fn wait(&self, over: impl Fn() -> bool) {
        let begun = Instant::now();
        while unix() < self.ready && begun.elapsed().as_secs() < 30 && !over() {
            thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Stream {
    fn add_cookies(&mut self, cookies: &[Cookie]) {
        for f in self.views.iter_mut().chain(&mut self.sounds) {
            f.cookies = cookie_lines(cookies, &f.url);
        }
    }
}

/// Vælger det format, der er tættest på 480p: skarpt nok til et preview og hurtigt at hente.
fn stream_of(e: &Value) -> Option<Stream> {
    let formats = e["formats"].as_array().map(Vec::as_slice).unwrap_or_default();
    let all = if formats.is_empty() { std::slice::from_ref(e) } else { formats };
    let now = unix();
    let late = |f: &Value| f["available_at"].as_f64().is_some_and(|t| t > now);
    let feed = |f: &Value| {
        // DASH ligger i mange små stykker; dér er det oversigten (manifestet), der kan afspilles.
        let pieces = f["protocol"].as_str().is_some_and(|p| p.contains("dash"));
        let url = f[if pieces { "manifest_url" } else { "url" }].as_str().filter(|u| is_link(u))?.to_string();
        let headers = f["http_headers"].as_object().or(e["http_headers"].as_object());
        let headers = headers.into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect();
        let ready = f["available_at"].as_f64().map_or(0.0, |t| t + 0.5);
        Some(Feed { url, headers, cookies: String::new(), ready })
    };
    let usable = |f: &&Value| f["ext"] != "mhtml" && !f["_type"].as_str().is_some_and(|t| t.starts_with("url")) && feed(f).is_some();
    // Den bedste af hver slags: siger siden nej til den ene, virker den anden tit.
    let first = |list: &[&Value]| {
        let mut kinds = HashSet::new();
        list.iter().filter(|f| kinds.insert(f["protocol"].as_str().unwrap_or_default().to_string())).take(3).filter_map(|f| feed(f)).collect::<Vec<_>>()
    };

    let mut views: Vec<&Value> = all.iter().filter(usable).filter(|f| f["vcodec"] != "none").collect();
    views.sort_by_key(|f| {
        let plain = f["protocol"].as_str().is_none_or(|p| p.starts_with("http") && !p.contains("dash"));
        // Ukendt højde kommer sidst: det kan være et lydspor, som yt-dlp ikke kender.
        f["height"].as_i64().map_or(100_000, |h| (h - 480).abs() * 2) + i64::from(!plain) + if late(f) { 300 } else { 0 }
    });
    let mut sounds: Vec<&Value> = all.iter().filter(usable).filter(|f| f["vcodec"] == "none" && f["acodec"] != "none").collect();
    sounds.sort_by_key(|f| {
        // Det oprindelige sprog før de oversatte, og så det, der er klar og ikke fylder for meget.
        let rate = f["abr"].as_f64().map_or(64, |a| (a as i64 - 128).abs());
        (-f["language_preference"].as_i64().unwrap_or(0), late(f), rate)
    });
    // Har billedet selv lyd, er det den, der skal høres.
    let own = views.first().filter(|f| f["acodec"] != "none").and_then(|f| feed(f));
    let sounds = own.into_iter().chain(first(&sounds)).collect();
    let views = first(&views);
    (!views.is_empty()).then_some(Stream { views, sounds })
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
    let Some((json, errors)) = run(c.args(["--", &target.url]), stop, None)? else { return Ok(None) };
    let v: Value = serde_json::from_slice(&json).unwrap_or_default();
    let e = if v["_type"] == "playlist" { &v["entries"][0] } else { &v };
    match stream_of(e) {
        Some(mut s) => {
            if let Some(v) = via {
                s.add_cookies(&v.cookies);
            }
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
    /// Der er ingen lyd at høre.
    Silent,
}

/// Hvor i videoen vi er, og hvornår det blev målt. `None`: pause, eller ikke begyndt.
type Clock = Mutex<Option<(f64, Instant)>>;

/// Lydens eget program, så det kan lukkes, når billedet er færdigt.
#[derive(Default)]
struct Voice {
    over: AtomicBool,
    pid: Mutex<Option<u32>>,
}

/// Afspiller videoen fra `start` sekunder i normal fart. Vender tilbage, når den er slut eller
/// bliver stoppet. Lyden kan tændes og slukkes undervejs med `sound`.
pub fn play(s: &Stream, start: f64, stop: &Stop, paused: &AtomicBool, sound: &AtomicBool, on: impl Fn(View) + Sync) -> Result<(), String> {
    let (clock, voice) = (Clock::default(), Voice::default());
    thread::scope(|scope| {
        scope.spawn(|| listen(s, stop, sound, &clock, &voice, &on));
        let mut r = Ok(());
        for v in &s.views {
            v.wait(|| stop.stopped());
            r = show(v, start, stop, paused, &clock, &on);
            if r.is_ok() || stop.stopped() {
                break;
            }
        }
        if r.is_ok() && !stop.stopped() {
            thread::sleep(Duration::from_millis(120)); // det sidste af lyden
        }
        voice.over.store(true, Ordering::Relaxed);
        if let Some(pid) = *voice.pid.lock().unwrap() {
            kill(pid);
        }
        r
    })
}

/// Lyden til et preview. Den følger billedets ur: er den bagud, springes der over, og er den
/// foran, ventes der. Slukket lyd spilles som stilhed, så den kan tændes igen med det samme.
fn listen(s: &Stream, stop: &Stop, sound: &AtomicBool, clock: &Clock, voice: &Voice, on: &(impl Fn(View) + Sync)) {
    let over = || voice.over.load(Ordering::Relaxed) || stop.stopped();
    // Går billedet i stå, skal lyden også vente.
    let now = || clock.lock().unwrap().map(|(at, seen)| at + seen.elapsed().as_secs_f64().min(0.25));
    if s.sounds.is_empty() {
        return on(View::Silent);
    }
    // Hent først lyden, når nogen vil høre den.
    while !sound.load(Ordering::Relaxed) || now().is_none() {
        if over() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let Some(mut speaker) = sound::Speaker::open() else { return on(View::Silent) };
    let mut gain = 0.0f32;
    for feed in &s.sounds {
        feed.wait(over);
        let (Some(exe), mut t) = (ffmpeg(), now().unwrap_or(0.0)) else { return };
        let mut c = command(&exe);
        c.args(["-v", "quiet"]);
        feed.open(&mut c, &format!("{t:.3}"));
        c.args(["-vn", "-sn", "-map", "0:a:0", "-ac", "2", "-ar", &sound::RATE.to_string(), "-f", "s16le", "-"]).stderr(Stdio::null());
        let mut child = {
            let mut pid = voice.pid.lock().unwrap();
            if over() {
                return;
            }
            let Ok(Some(child)) = stop.spawn(&mut c) else { return };
            *pid = Some(child.id());
            child
        };
        let mut out = BufReader::with_capacity(sound::CHUNK * 8, child.stdout.take().unwrap());
        let (mut raw, mut heard) = (vec![0u8; sound::CHUNK * 2], false);
        'all: while out.read_exact(&mut raw).is_ok() {
            heard = true;
            loop {
                if over() {
                    break 'all;
                }
                let Some(now) = now() else {
                    thread::sleep(Duration::from_millis(10));
                    continue;
                };
                let early = t - speaker.queued() - now;
                if early < -0.06 {
                    break;
                }
                if early <= 0.01 && speaker.room() {
                    let goal = if sound.load(Ordering::Relaxed) { 1.0 } else { 0.0 };
                    let mut pcm = [0i16; sound::CHUNK];
                    for (to, from) in pcm.chunks_exact_mut(2).zip(raw.chunks_exact(4)) {
                        gain += (goal - gain).clamp(-0.002, 0.002); // blødt, så det ikke knalder
                        to[0] = (f32::from(i16::from_le_bytes([from[0], from[1]])) * gain) as i16;
                        to[1] = (f32::from(i16::from_le_bytes([from[2], from[3]])) * gain) as i16;
                    }
                    speaker.write(&pcm);
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            t += sound::CHUNK_TIME;
        }
        *voice.pid.lock().unwrap() = None;
        let _ = child.kill();
        let _ = child.wait();
        stop.ended(child.id());
        if heard || over() {
            return;
        }
    }
    on(View::Silent);
}

/// Billederne fra én adresse. ffmpeg venter af sig selv, når der ikke læses, så pause er bare at vente.
fn show(s: &Feed, start: f64, stop: &Stop, paused: &AtomicBool, clock: &Clock, on: &(impl Fn(View) + Sync)) -> Result<(), String> {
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
    let (opened, refused) = thread::scope(|scope| {
        let log = scope.spawn(move || {
            let (mut opened, mut refused) = (false, false);
            for line in err.split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line);
                if let Some(d) = line.trim().strip_prefix("Duration: ").and_then(|d| seconds(d.split(',').next()?)) {
                    on(View::Length(d));
                }
                opened |= line.starts_with("Input #0");
                refused |= line.contains("403 Forbidden") || line.contains("401 Unauthorized");
            }
            (opened, refused)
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
                    *clock.lock().unwrap() = None;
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
            let at = start + f64::from(frames) / VIEW_FPS;
            on(View::Frame(frame, at));
            *clock.lock().unwrap() = Some((at, begun + due));
            frames += 1;
        }
        drop(out);
        let _ = child.wait();
        log.join().unwrap_or_default()
    });
    stop.ended(child.id());
    match frames {
        0 if stop.stopped() => Ok(()),
        0 if refused => Err("The site doesn’t allow a preview, but you may still be able to download the video.".into()),
        // Spolet helt til slutningen: der er ikke flere billeder, men det er ikke en fejl.
        0 if start > 0.0 && opened => Ok(()),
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
    /// Skru op for videoer, der er lave fra siden.
    pub louder: bool,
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
            if want.louder && !existed {
                louder(&file, stop, &mut report);
            }
            State::Done { file, existed }
        }
        _ => State::Failed(explain(&errors)),
    }
}

// ------------------------------------------------------------------ lydstyrke

/// Så høj skal lyden være (LUFS). Musik ligger typisk på -9 til -12, og mange opslag langt under.
const LOUD: f64 = -11.0;

/// Hvor mange dB der skal skrues op, ud fra lydstyrken og det højeste udsving. Høj lyd røres
/// aldrig. En film med stort spænd får kun lidt, så eksplosionerne ikke bliver mast flade.
fn boost(level: f64, peak: f64) -> Option<f64> {
    let gain = (LOUD - level).min((-1.0 - peak).max(0.0) + 8.0).min(24.0);
    (level > -55.0 && gain >= 1.5).then_some(gain)
}

/// Kører ffmpeg og melder, hvor mange sekunder den er nået. Giver det, den skrev.
fn ffmpeg_run(c: &mut Command, stop: &Stop, mut at: impl FnMut(f64)) -> Option<String> {
    let mut child = stop.spawn(c).ok()??;
    let mut stderr = child.stderr.take()?;
    let log = thread::spawn(move || {
        let mut b = Vec::new();
        let _ = stderr.read_to_end(&mut b);
        String::from_utf8_lossy(&b).into_owned()
    });
    for line in BufReader::new(child.stdout.take()?).lines().map_while(Result::ok) {
        if let Some(t) = line.strip_prefix("out_time=").and_then(seconds) {
            at(t);
        }
    }
    let ok = child.wait().is_ok_and(|s| s.success());
    stop.ended(child.id());
    let log = log.join().ok()?;
    (ok && !stop.stopped()).then_some(log)
}

/// Lydstyrken (LUFS), det højeste udsving (dB) og længden af en fil.
fn sound_level(file: &Path, stop: &Stop) -> Option<(f64, f64, f64)> {
    let mut c = command(&ffmpeg()?);
    c.args(["-hide_banner", "-nostats", "-progress", "pipe:1", "-i"]).arg(file);
    c.args(["-map", "0:a:0", "-af", "ebur128=peak=sample:framelog=quiet", "-f", "null", "NUL"]);
    let mut length = 0.0;
    let log = ffmpeg_run(&mut c, stop, |t| length = t)?;
    let end = log.rsplit("Summary:").next()?;
    let number = |name: &str| end.lines().find_map(|l| l.trim().strip_prefix(name)?.split_whitespace().next()?.parse::<f64>().ok());
    Some((number("I:")?, number("Peak:")?, length))
}

/// Skruer op for en fil, der er for lav. Billedet røres ikke. Går noget galt, eller trykkes der
/// stop, bliver filen, som den var.
fn louder(file: &Path, stop: &Stop, report: &mut impl FnMut(String, f32)) -> Option<()> {
    let ext = file.extension()?.to_str()?.to_lowercase();
    let codec: &[&str] = match ext.as_str() {
        "mp3" => &["libmp3lame", "-q:a", "0"],
        "mp4" | "m4a" | "mov" | "mkv" => &["aac", "-b:a", "256k"],
        "webm" => &["libopus", "-b:a", "160k"],
        "wav" => &["pcm_s16le"],
        _ => return None,
    };
    report("Checking the sound level…".into(), 1.0);
    let (level, peak, length) = sound_level(file, stop)?;
    let gain = boost(level, peak)?;
    let dir = std::env::temp_dir().join("VideoHunter");
    std::fs::create_dir_all(&dir).ok()?;
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let new = dir.join(format!("louder-{}-{}.{ext}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
    let mut c = command(&ffmpeg()?);
    c.args(["-v", "error", "-nostats", "-progress", "pipe:1", "-y", "-i"]).arg(file);
    c.args(["-map", "0:v?", "-map", "0:a", "-map", "0:s?", "-c", "copy", "-c:a"]).args(codec);
    // Begrænseren tager toppene, så det ikke skratter.
    c.args(["-af", &format!("volume={gain:.1}dB:precision=double,alimiter=limit=0.89:level=false:attack=5:release=80")]).arg(&new);
    let made = ffmpeg_run(&mut c, stop, |t| {
        report(format!("Making the sound louder…  {:.0}%", (t / length.max(0.1)).clamp(0.0, 1.0) * 100.0), 1.0);
    });
    let done = made.and_then(|_| {
        if std::fs::rename(&new, file).is_ok() {
            return Some(());
        }
        // Et andet drev: læg den ved siden af først, så filen aldrig er halv.
        let near = file.with_extension(format!("louder.{ext}"));
        let moved = std::fs::copy(&new, &near).and_then(|_| std::fs::rename(&near, file));
        if moved.is_err() {
            let _ = std::fs::remove_file(&near);
        }
        moved.ok()
    });
    let _ = std::fs::remove_file(&new);
    done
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
    fn soegningen_fortaeller_hvad_den_laver() {
        let mut list = String::new();
        let mut say = |l: &str| step(l, &mut list);
        for (line, want) in [
            ("[youtube] Extracting URL: https://www.youtube.com/watch?v=x", None),
            ("[youtube] x: Downloading webpage\r\n", Some("Reading the page…")),
            ("[youtube] x: Downloading tv samsung player API JSON", Some("Getting the video’s details…")),
            ("[youtube] [jsc:deno] Solving JS challenges using deno", Some("Getting the video’s details…")),
            ("[youtube] x: Downloading m3u8 information", Some("Checking which qualities there are…")),
            ("[info] x: Downloading 1 format(s): 401+258", None),
            ("[generic] plyr: Extracting information", Some("Looking for videos on the page…")),
            ("null", None),
            ("[download] Downloading playlist: Blender - Videos", Some("Reading “Blender - Videos”…")),
            ("[youtube:tab] UCSM page 12: Downloading API JSON", Some("Reading “Blender - Videos”  ·  page 12")),
            ("[youtube:tab] Playlist Blender - Videos: Downloading 1219 items of 1219", Some("Found 1219 videos in “Blender - Videos”. Making the list…")),
            ("[download] Downloading item 7 of 1219", None),
        ] {
            assert_eq!(say(line).as_deref(), want, "{line}");
        }
        assert_eq!((host("https://www.dr.dk/tv/x"), host("http://127.0.0.1:8791/a")), ("dr.dk", "127.0.0.1:8791"));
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
    fn hvor_meget_der_skrues_op() {
        assert!((boost(-17.2, -8.2).unwrap() - 6.2).abs() < 0.01); // lavt opslag: hele vejen op
        assert!((boost(-30.4, -0.2).unwrap() - 8.0).abs() < 0.01); // film: kun lidt
        assert_eq!((boost(-9.0, -0.1), boost(-12.0, -3.0), boost(-70.0, -60.0)), (None, None, None)); // høj, næsten høj og stille
        assert_eq!(boost(-50.0, -40.0), Some(24.0));
    }

    #[test]
    #[ignore]
    fn net_lav_lyd_bliver_hoejere() {
        let (base, out) = site("højere");
        let (t, stop) = (Target::new(format!("{base}/lyd.mp4"), None), Stop::default());
        for q in ["1080", "mp3", "m4a", "wav"] {
            let mut said = Vec::new();
            let make = |louder, folder: &str, said: &mut Vec<String>| {
                let want = Want { quality: q.into(), louder, ..Default::default() };
                let State::Done { file, existed: false } = download(&t, &out.join(folder), &want, &stop, |t, _| said.push(t)) else { panic!("{q}") };
                file
            };
            let (before, after) = (make(false, "som den er", &mut Vec::new()), make(true, "op", &mut said));
            let (a, b) = (sound_level(&before, &stop).unwrap(), sound_level(&after, &stop).unwrap());
            println!("{q}: {:.1} -> {:.1} LUFS, top {:.1}", a.0, b.0, b.1);
            assert!(a.0 < -18.0 && (b.0 - LOUD).abs() < 1.0 && b.1 < 0.0 && (a.2 - b.2).abs() < 0.15);
            assert!(said.iter().any(|s| s.starts_with("Making the sound louder")));
            let picture = |f: &Path| probe(f, "stream=codec_name,width,nb_frames").lines().filter(|l| l.contains("264")).map(String::from).collect::<Vec<_>>();
            assert_eq!(picture(&before), picture(&after)); // samme billeder, intet mangler
        }
        assert_eq!(count(&out.join("op")), 4); // ingen rester
    }

    #[test]
    fn klip_og_undertekster() {
        let w = Want { quality: "720".into(), clip: Some((65.0, Some(90.5))), subs: "both".into(), louder: false };
        assert!(w.end().ends_with(" (1m05.0s-1m30.5s)"));
        let a = download_args(&Target::new("https://a.dk", None), Path::new("x"), &w);
        assert!(a.contains(&"*65.0-90.5".to_string()) && a.contains(&"--embed-subs".to_string()));
        let a = download_args(&Target::new("https://a.dk", None), Path::new("x"), &Want { quality: "mp3".into(), clip: Some((5.0, None)), subs: "da".into(), louder: false });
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
    fn hele_opslaget_paa_x() {
        let post = "https://x.com/a_b/status/123";
        for link in ["/video/1", "/video/2", "/photo/1?s=20", ""] {
            assert_eq!(links_in(&format!("{post}{link}")), [post]);
        }
        assert_eq!(links_in(&format!("{post}/video/1 {post}/video/2")), [post]); // samme opslag to gange
        for same in ["https://x.com/a/status/123?s=20", "https://x.com/a", "https://www.x.com/status/video/1", "https://a.dk/status/123/video/1"] {
            assert_eq!(links_in(same), [same]);
        }
        assert!(has_comments(post) && !has_comments("https://x.com/a") && !has_comments("https://a.dk/status/123"));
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
        assert_eq!((s.views[0].url.as_str(), s.views[0].headers.len()), ("https://v.example/360avc1", 1));
        assert_eq!(s.sounds.len(), 2); // billedet kan selv have lyd, og der er et lydspor
        assert!(stream_of(&json!({"_type": "url", "url": "https://y.example/1"})).is_none());
        assert_eq!(seconds("00:01:11.26"), Some(71.26));
    }

    #[test]
    fn preview_venter_ikke_paa_reklamer() {
        let f = |id: &str, proto: &str, h: Option<u32>, wait: f64| {
            let (v, a) = if h.is_some() { ("avc1", "none") } else { ("none", "mp4a") };
            json!({"url": format!("https://v.example/{id}"), "height": h, "vcodec": v, "acodec": a, "protocol": proto, "available_at": unix() + wait, "abr": if h.is_some() { None } else { Some(128) }})
        };
        // Som YouTube: de almindelige filer afvises de første sekunder, men ikke de andre.
        let mut dub = f("dansk", "https", None, -2.0);
        dub["language_preference"] = json!(-10);
        let v = json!({"formats": [f("480", "https", Some(480), 4.0), f("480m", "m3u8_native", Some(480), -2.0), f("720", "https", Some(720), -2.0), dub, f("lyd", "https", None, 4.0), f("lydm", "m3u8_native", None, -2.0)]});
        let s = stream_of(&v).unwrap();
        let urls = |l: &[Feed]| l.iter().map(|f| f.url[18..].to_string()).collect::<Vec<_>>();
        assert_eq!((urls(&s.views), urls(&s.sounds)), (vec!["480m".into(), "480".into()], vec!["lydm".into(), "lyd".into()]));
        // Er der kun den, der ikke er klar endnu, ventes der.
        let s = stream_of(&json!({"formats": [f("480", "https", Some(480), 1.0)]})).unwrap();
        let begun = Instant::now();
        s.views[0].wait(|| false);
        assert!((1.0..2.5).contains(&begun.elapsed().as_secs_f64()) && s.sounds.is_empty());
    }

    #[test]
    #[ignore]
    fn net_preview_lyden_passer_til_billedet() {
        use crate::sound::pretend::HEARD;
        let (base, _) = site("lyd");
        // Et hvidt billede og en tone begynder begge ved 4 sekunder. Den første adresse virker ikke.
        let feed = |n: &str| Feed { url: format!("{base}/{n}.mp4"), headers: vec![], cookies: String::new(), ready: 0.0 };
        let both = || vec![feed("findesikke"), feed("synk")];
        let s = Stream { views: both(), sounds: both() };
        let (stop, sound, paused) = (Stop::default(), AtomicBool::new(true), AtomicBool::new(false));
        HEARD.lock().unwrap().clear();
        let white = Mutex::new(None);
        let resumed = Mutex::new(None);
        let r = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(1400));
                paused.store(true, Ordering::Relaxed); // en pause må ikke skille dem ad
                thread::sleep(Duration::from_millis(700));
                paused.store(false, Ordering::Relaxed);
                *resumed.lock().unwrap() = Some(Instant::now());
            });
            play(&s, 2.0, &stop, &paused, &sound, |v| if let View::Frame(f, at) = v {
                if f[(180 * 640 + 320) * 4] > 200 {
                    white.lock().unwrap().get_or_insert_with(Instant::now);
                }
                if at > 5.0 {
                    sound.store(false, Ordering::Relaxed);
                }
            })
        });
        assert!(r.is_ok(), "{r:?}");
        let heard = HEARD.lock().unwrap();
        let tone = heard.iter().find(|h| h.1 > 1000).expect("lyd").0;
        let white = white.lock().unwrap().unwrap();
        let apart = tone.saturating_duration_since(white).max(white.saturating_duration_since(tone));
        println!("lyd og billede: {} ms fra hinanden", apart.as_millis());
        assert!(apart < Duration::from_millis(90) && resumed.lock().unwrap().is_some_and(|t| t < white));
        // Slukket: resten er stilhed.
        assert!(heard.len() > 100 && heard[heard.len() - 20..].iter().all(|h| h.1 == 0));
    }

    /// VH_LINKS som "antal=link". Viser, hvad der findes, og at hver video kan slås op for sig.
    #[test]
    #[ignore]
    fn link_rigtige_opslag() {
        for (want, link) in std::env::var("VH_LINKS").unwrap().split_whitespace().map(|w| w.split_once('=').unwrap()) {
            let (stop, links) = (Stop::default(), links_in(link));
            let l = lookup(&links[0], &stop, &Watch::default()).unwrap().unwrap();
            println!("{link}: {:?}", l.videos.iter().map(|v| (v.duration, v.target.item, v.height)).collect::<Vec<_>>());
            assert_eq!(l.videos.len().to_string(), want);
            let own: HashSet<String> = l.videos.iter().map(|v| resolve(&v.target, &stop).unwrap().unwrap().views[0].url.clone()).collect();
            assert_eq!(own.len(), l.videos.len());
        }
    }

    /// VH_LINKS: links til rigtige videoer. Springes over i den almindelige kørsel.
    #[test]
    #[ignore]
    fn link_rigtige_preview_med_lyd() {
        use crate::sound::pretend::HEARD;
        for url in std::env::var("VH_LINKS").unwrap().split_whitespace() {
            let (stop, begun) = (Stop::default(), Instant::now());
            let s = resolve(&Target::new(url, None), &stop).unwrap().unwrap();
            let found = begun.elapsed().as_secs_f64();
            HEARD.lock().unwrap().clear();
            let first = Mutex::new(None);
            let r = play(&s, 0.0, &stop, &AtomicBool::new(false), &AtomicBool::new(true), |v| match v {
                View::Frame(_, at) => {
                    first.lock().unwrap().get_or_insert_with(|| begun.elapsed().as_secs_f64());
                    if at > 6.0 {
                        let stop = stop.clone();
                        thread::spawn(move || stop.stop());
                    }
                }
                View::Silent => println!("ingen lyd"),
                View::Length(_) => {}
            });
            let heard = HEARD.lock().unwrap();
            let loud = heard.iter().filter(|h| h.1 > 300).count();
            println!("{url}: fundet {found:.1} s, billede {:.1?} s, {} stykker lyd, {loud} kan høres, {r:?}", first.lock().unwrap(), heard.len());
            assert!(r.is_ok() && first.lock().unwrap().is_some() && loud > 20);
        }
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
            let r = play(&s, start, stop, &AtomicBool::new(paused), &AtomicBool::new(false), |v| match v {
                View::Frame(f, t) => seen.lock().unwrap().push((t, f.iter().any(|b| *b > 60 && *b < 255))),
                View::Length(l) => *len.lock().unwrap() = l,
                View::Silent => panic!("videoen har lyd"),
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

        let gone = Stream { views: vec![Feed { url: format!("{base}/findesikke.mp4"), headers: vec![], cookies: String::new(), ready: 0.0 }], sounds: vec![] };
        assert!(play(&gone, 0.0, &Stop::default(), &AtomicBool::new(false), &AtomicBool::new(false), |_| {}).is_err());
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
            let r = play(s, 0.0, &done, &AtomicBool::new(false), &AtomicBool::new(false), |v| if let View::Frame(..) = v && n.fetch_add(1, Ordering::Relaxed) == 5 { let d = done.clone(); thread::spawn(move || d.stop()); });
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

    /// VH_LINKS: et opslag på X. Åbner et almindeligt browservindue i 20 sekunder, uden login.
    #[test]
    #[ignore]
    fn link_rigtige_kommentarer_synligt() {
        let (stop, watch) = (Stop::default(), Arc::new(Watch::default()));
        let w = watch.clone();
        thread::spawn(move || {
            for i in 0..20 {
                thread::sleep(Duration::from_secs(1));
                println!("{i}: {} fundet", w.found.load(Ordering::Relaxed));
            }
            w.finish.store(true, Ordering::Relaxed);
        });
        let l = browse(&std::env::var("VH_LINKS").unwrap(), &stop, &watch, true).unwrap().unwrap();
        println!("{:#?}", l.videos.iter().map(|v| (&v.title, v.duration, &v.target.url)).collect::<Vec<_>>());
    }

    #[test]
    #[ignore]
    fn net_browser_videoer_i_kommentarer() {
        // En side bygget som X: to svar med video, ét uden, og den samme video citeret igen.
        let l = hard("opslag.html", "kommentarer", false);
        let mut names: Vec<_> = l.videos.iter().map(|v| v.title.as_str()).collect();
        names.sort();
        assert_eq!(names, ["Anna svarer (1)", "Bo svarer (1)"]);
        assert!(l.videos.iter().all(|v| v.target.url.contains("/status/")));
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
