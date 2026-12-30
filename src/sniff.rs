//! Åbner en side i pc'ens egen Chrome eller Edge og lytter efter de videoer, siden henter.
//!
//! Mange sider sætter først videoen ind med JavaScript, så den ikke kan findes i selve siden.
//! Browseren får sin egen tomme profil, som slettes bagefter: brugerens egne faner, logins og
//! historik bliver ikke rørt. Den styres over en lokal forbindelse (Chrome DevTools Protocol).

use crate::engine::{self, Stop};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Det, vinduet viser og styrer, mens der søges.
#[derive(Default)]
pub struct Watch {
    pub stage: Mutex<String>,
    pub found: AtomicUsize,
    /// Brugeren er færdig i browservinduet.
    pub finish: AtomicBool,
}

impl Watch {
    pub fn say(&self, text: &str) {
        *self.stage.lock().unwrap() = text.into();
    }
}

#[derive(Clone, Debug)]
pub struct Media {
    pub url: String,
    pub headers: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cookie {
    pub domain: String,
    pub path: String,
    pub name: String,
    pub value: String,
    pub secure: bool,
    pub expires: i64,
}

#[derive(Default, Debug)]
pub struct Page {
    pub url: String,
    pub title: String,
    pub media: Vec<Media>,
    /// Kendte afspillere fra andre sider (YouTube, Vimeo ...), som yt-dlp selv kan slå op.
    pub embeds: Vec<String>,
    /// Opslag og svar på X, der har en video.
    pub posts: Vec<String>,
    pub cookies: Vec<Cookie>,
}

pub fn browser() -> Option<PathBuf> {
    let roots: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"].iter().filter_map(std::env::var_os).map(PathBuf::from).collect();
    [r"Google\Chrome\Application\chrome.exe", r"Microsoft\Edge\Application\msedge.exe", r"BraveSoftware\Brave-Browser\Application\brave.exe"]
        .iter()
        .flat_map(|exe| roots.iter().map(move |r| r.join(exe)))
        .find(|p| p.is_file())
}

// ------------------------------------------------------------------ hvad er en video?

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Sure,
    /// Kan også være en stump af en video. Bruges kun, hvis der ikke er andet.
    Maybe,
}

fn path_of(url: &str) -> String {
    url.split(['?', '#']).next().unwrap_or(url).to_lowercase()
}

fn kind(url: &str, mime: &str, how: &str) -> Option<Kind> {
    let (path, mime) = (path_of(url), mime.to_lowercase());
    let ends = |x: &[&str]| x.iter().any(|e| path.ends_with(e));
    if !engine::is_link(url) || ends(&[".ts", ".m4s", ".aac", ".vtt", ".key", ".jpg", ".png", ".gif"]) || mime == "video/mp2t" {
        return None;
    }
    if mime.contains("mpegurl") || mime.contains("dash+xml") || ends(&[".m3u8", ".mpd"]) {
        return Some(Kind::Sure);
    }
    let file = ends(&[".mp4", ".m4v", ".webm", ".mov", ".mkv", ".flv"]);
    match how {
        "Media" if mime.starts_with("video/") || file => Some(Kind::Sure),
        _ if mime.starts_with("video/") => Some(Kind::Maybe),
        _ => None,
    }
}

/// Adresserne på de kvaliteter, lydspor og undertekster, som en HLS-video er sat sammen af. Tom,
/// når oversigten ikke er den øverste.
fn parts_of(url: &str, body: &str) -> Vec<String> {
    if !body.contains("#EXT-X-STREAM-INF") {
        return vec![];
    }
    let uri = |l: &str| Some(l.split_once("URI=\"")?.1.split_once('"')?.0.to_string());
    let lines = body.lines().map(str::trim).filter(|l| !l.is_empty());
    lines.filter_map(|l| if l.starts_with('#') { uri(l) } else { Some(l.into()) }).map(|l| join(url, &l)).filter(|u| u != url).collect()
}

fn unbase64(s: &str) -> String {
    let (mut out, mut bits, mut n) = (Vec::with_capacity(s.len() * 3 / 4), 0u32, 0);
    for b in s.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        bits = bits << 6 | u32::from(v);
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// En adresse, der er skrevet i forhold til en anden.
fn join(base: &str, link: &str) -> String {
    if engine::is_link(link) {
        return link.into();
    }
    let bare = base.split(['?', '#']).next().unwrap_or(base);
    let (scheme, rest) = bare.split_once("://").unwrap_or(("https", bare));
    if let Some(l) = link.strip_prefix("//") {
        return format!("{scheme}://{l}");
    }
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (link, query) = link.split_once('?').map_or((link, String::new()), |(l, q)| (l, format!("?{q}")));
    let mut dirs: Vec<&str> = if link.starts_with('/') { vec![] } else { path.split('/').collect() };
    dirs.pop();
    for d in link.trim_start_matches('/').split('/') {
        match d {
            "." => {}
            ".." => {
                dirs.pop();
            }
            d => dirs.push(d),
        }
    }
    format!("{scheme}://{host}/{}{query}", dirs.join("/"))
}

/// Svaret, hvor X sender opslaget og kommentarerne til siden.
fn is_talk(url: &str) -> bool {
    url.contains("/graphql/") && path_of(url).ends_with("/tweetdetail")
}

fn is_embed(url: &str) -> bool {
    let low = url.to_lowercase();
    let rest = low.split("://").nth(1).unwrap_or("");
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    ["youtube.com/embed/", "youtube-nocookie.com/embed/", "player.vimeo.com/video/", "dailymotion.com/embed/", "geo.dailymotion.com/player", "player.twitch.tv/",
     "clips.twitch.tv/embed", "facebook.com/plugins/video", "tiktok.com/embed", "tiktok.com/player", "streamable.com/", "rumble.com/embed/", "odysee.com/$/embed",
     "fast.wistia.net/embed/", "fast.wistia.com/embed/", "player.bilibili.com/", "ok.ru/videoembed/", "players.brightcove.net/", "platform.twitter.com/embed/tweet"]
        .iter()
        .any(|e| rest.starts_with(e))
}

// ------------------------------------------------------------------ forbindelsen

/// Den lille del af WebSocket, der skal til for at tale med browseren på denne pc.
struct Socket {
    tcp: TcpStream,
    buf: Vec<u8>,
    message: Vec<u8>,
    next: u64,
}

impl Socket {
    fn open(port: u16, path: &str) -> Option<Self> {
        let mut tcp = TcpStream::connect(("127.0.0.1", port)).ok()?;
        tcp.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        write!(tcp, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dmlkZW9oZW50ZXIxMjM0NQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").ok()?;
        let mut head = Vec::new();
        let mut b = [0];
        while !head.ends_with(b"\r\n\r\n") {
            tcp.read_exact(&mut b).ok()?;
            head.push(b[0]);
        }
        tcp.set_read_timeout(Some(Duration::from_millis(50))).ok()?;
        head.starts_with(b"HTTP/1.1 101").then_some(Self { tcp, buf: Vec::new(), message: Vec::new(), next: 0 })
    }

    fn frame(&mut self, opcode: u8, data: &[u8]) -> bool {
        let mut f = vec![0x80 | opcode];
        match data.len() {
            n if n < 126 => f.push(0x80 | n as u8),
            n if n < 65536 => {
                f.push(0x80 | 126);
                f.extend((n as u16).to_be_bytes());
            }
            n => {
                f.push(0x80 | 127);
                f.extend((n as u64).to_be_bytes());
            }
        }
        f.extend([0; 4]); // masken skal være der, men må godt være nul
        f.extend(data);
        self.tcp.write_all(&f).is_ok()
    }

    /// Sender en kommando og giver dens nummer. En afbrudt forbindelse opdages, når der læses.
    fn send(&mut self, session: Option<&str>, method: &str, params: Value) -> u64 {
        self.next += 1;
        let mut m = json!({"id": self.next, "method": method, "params": params});
        if let Some(s) = session {
            m["sessionId"] = s.into();
        }
        self.frame(1, m.to_string().as_bytes());
        self.next
    }

    /// `Ok(None)`: intet nyt lige nu. `Err`: browseren er lukket.
    fn read(&mut self) -> Result<Option<Value>, ()> {
        loop {
            while let Some((fin, op, data)) = take_frame(&mut self.buf) {
                match op {
                    8 => return Err(()),
                    9 => {
                        self.frame(10, &data);
                    }
                    0..=2 => {
                        self.message.extend(data);
                        if fin {
                            let m = std::mem::take(&mut self.message);
                            return Ok(Some(serde_json::from_slice(&m).unwrap_or_default()));
                        }
                    }
                    _ => {}
                }
            }
            let mut chunk = [0; 65536];
            match self.tcp.read(&mut chunk) {
                Ok(0) => return Err(()),
                Ok(n) => self.buf.extend(&chunk[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return Ok(None),
                Err(_) => return Err(()),
            }
        }
    }
}

fn take_frame(buf: &mut Vec<u8>) -> Option<(bool, u8, Vec<u8>)> {
    let (a, b) = (*buf.first()?, *buf.get(1)?);
    let (len, start): (usize, usize) = match b & 127 {
        126 => (u16::from_be_bytes(buf.get(2..4)?.try_into().ok()?) as usize, 4),
        127 => (u64::from_be_bytes(buf.get(2..10)?.try_into().ok()?) as usize, 10),
        n => (n as usize, 2),
    };
    let end = start.checked_add(len)?;
    let data = buf.get(start..end)?.to_vec();
    buf.drain(..end);
    Some((a & 128 != 0, a & 15, data))
}

// ------------------------------------------------------------------ på siden

/// Kører i hver ramme på siden cirka én gang i sekundet. AUTO starter afspilleren: først ved at
/// afspille videoen direkte, og ellers ved at trykke på noget, der ligner en afspilknap.
const PROBE: &str = r#"(()=>{
const S=window.__vh||(window.__vh={n:0,hit:new Set()});S.n++;
const abs=u=>{try{return new URL(u,document.baseURI).href}catch{return ''}};
const list=()=>{const a=[];return[a,u=>{u=u&&abs(u);if(u&&/^https?:/.test(u)&&!a.includes(u)&&a.length<80)a.push(u)}]};
const [sure,addSure]=list(),[maybe,addMaybe]=list(),[frames,addFrame]=list();
const vids=[...document.querySelectorAll('video')];
vids.forEach(v=>{const s=v.querySelector('source');addSure(v.currentSrc||v.src||(s&&s.src))});
document.querySelectorAll('iframe').forEach(f=>addFrame(f.src||f.dataset.src));
document.querySelectorAll('meta[property^="og:video"],meta[name="twitter:player:stream"]').forEach(m=>{if(/\.(mp4|m3u8|mpd|webm)(\?|$)/i.test(m.content))addMaybe(m.content)});
if(S.n%3==0){const h=document.documentElement.innerHTML.slice(0,4e6).replace(/\\\//g,'/').replace(/&amp;|\\u0026/g,'&');
for(const m of h.matchAll(/https?:\/\/[^\s"'<>\\]+?\.(?:m3u8|mpd|mp4|webm)(?:\?[^\s"'<>\\]*)?(?=["'<\s\\]|$)/gi))addMaybe(m[0])}
if(AUTO){
if(S.n<8)vids.forEach(v=>{if(v.paused){v.muted=true;const p=v.play();p&&p.catch(()=>{})}});
if(S.n==2||S.n==4)window.scrollTo(0,S.n==2?document.body.scrollHeight:0);
if(S.n>2&&S.n<9&&!vids.some(v=>!v.paused&&v.readyState>1)){
const q='.vjs-big-play-button,.jw-icon-display,.jw-display-icon-container,.plyr__control--overlaid,.ytp-large-play-button,.fp-play,.mejs__overlay-button,[data-plyr="play"],button[aria-label*="play" i],[role=button][aria-label*="play" i],button[title*="play" i],[class*="play-button" i],[class*="playbutton" i],[class*="play_button" i],[class*="btn-play" i],[class*="play-btn" i],[class*="big-play" i],[id*="play-button" i],[id*="playbutton" i],button[class*="play" i]';
const e=[...document.querySelectorAll(q)].find(e=>{const l=e.closest('a[href]');return !S.hit.has(e)&&e.offsetWidth>8&&e.offsetHeight>8&&!(l&&/^https?:/.test(l.href)&&l.href.split('#')[0]!==location.href.split('#')[0])});
if(e){S.hit.add(e);e.click()}}}
const [posts,addPost]=list();
if(ONX)document.querySelectorAll('article').forEach(a=>{if(a.querySelector('video,[data-testid="videoPlayer"],img[src*="video_thumb"]'))
a.querySelectorAll('a[href*="/status/"]').forEach(l=>{const m=new URL(l.href,location.href);const p=m.pathname.match(/^\/\w+\/status\/\d+/);if(p&&m.origin===location.origin)addPost(m.origin+p[0])})});
const og=document.querySelector('meta[property="og:title"]');
return JSON.stringify({top:window===window.top,url:location.href,title:(og&&og.content)||document.title||'',sure,maybe,frames,posts})})()"#;

/// Nummeret på et opslag på X.
pub fn post_id(link: &str) -> Option<&str> {
    let rest = link.split_once("/status/")?.1;
    let id = &rest[..rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len())];
    (!id.is_empty()).then_some(id)
}

/// Læser den samtale, X selv sender til siden: numrene på de svar, der har en video, og på de
/// opslag, der ikke hører til samtalen (reklamer og forslag).
fn talk(body: &Value, main: &str) -> (Vec<String>, Vec<String>) {
    fn walk<'a>(v: &'a Value, all: &mut Vec<(&'a str, &'a str, bool)>) {
        match v {
            Value::Object(o) => {
                if let (Some(id), Some(of)) = (v["id_str"].as_str(), v["conversation_id_str"].as_str()) {
                    let media = v["extended_entities"]["media"].as_array();
                    let video = media.into_iter().flatten().any(|m| matches!(m["type"].as_str(), Some("video" | "animated_gif")));
                    all.push((id, of, video));
                }
                o.values().for_each(|v| walk(v, all));
            }
            Value::Array(a) => a.iter().for_each(|v| walk(v, all)),
            _ => {}
        }
    }
    let mut all = Vec::new();
    walk(body, &mut all);
    let ours = all.iter().find(|t| t.0 == main).map_or(main, |t| t.1);
    let ids = |keep: &dyn Fn(&(&str, &str, bool)) -> bool| all.iter().filter(|t| keep(t)).map(|t| t.0.to_string()).collect();
    (ids(&|t| t.1 == ours && t.2), ids(&|t| t.1 != ours))
}

/// Åbner siden og samler det, den afspiller. `show`: i et synligt vindue, hvor brugeren selv
/// logger ind og trykker play. `Ok(None)`: stoppet.
pub fn visit(url: &str, stop: &Stop, watch: &Watch, show: bool) -> Result<Option<Page>, String> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    watch.found.store(0, Ordering::Relaxed);
    let exe = browser().ok_or("Chrome or Edge is needed for this page, but neither was found.")?;
    let home = temp().join(format!("browser-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).map_err(|e| format!("The browser could not be started: {e}"))?;
    let mut c = Command::new(exe);
    c.arg(format!("--user-data-dir={}", home.display()))
        .args(["--remote-debugging-port=0", "--no-first-run", "--no-default-browser-check", "--disable-extensions", "--disable-sync", "--disable-features=msImplicitSignin"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if show {
        c.args(["--new-window", "--window-size=1200,820"]);
        if cfg!(test) {
            c.arg("--window-position=-32000,-32000");
        }
    } else {
        // Uden grafikkortet: siden skal ikke ses, og det gør den skjulte browser lettere for pc'en.
        c.args(["--headless=new", "--disable-gpu", "--mute-audio", "--autoplay-policy=no-user-gesture-required", "--window-size=1280,900"]);
    }
    let result = match stop.spawn(c.arg("about:blank")) {
        Ok(Some(mut child)) => {
            let r = connect(&home).map(|s| Session::new(s, url, watch, show).run(stop));
            // Browseren har fået besked på at lukke; hjælp til, hvis den ikke gør det.
            let t = Instant::now();
            while matches!(child.try_wait(), Ok(None)) && t.elapsed() < Duration::from_secs(3) {
                thread::sleep(Duration::from_millis(40));
            }
            if matches!(child.try_wait(), Ok(None)) {
                engine::kill(child.id());
                let _ = child.wait();
            }
            stop.ended(child.id());
            r.unwrap_or_else(|| Err("The browser did not start correctly. Try again.".into())).map(Some)
        }
        Ok(None) => Ok(None),
        Err(e) => Err(e),
    };
    for _ in 0..25 {
        if std::fs::remove_dir_all(&home).is_ok() || !home.exists() {
            break;
        }
        thread::sleep(Duration::from_millis(120));
    }
    if stop.stopped() { Ok(None) } else { result }
}

pub fn temp() -> PathBuf {
    std::env::temp_dir().join("VideoHunter")
}

/// Rydder op efter en tidligere gang, hvor programmet blev lukket midt i det hele.
pub fn tidy() {
    for e in std::fs::read_dir(temp()).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a > Duration::from_secs(86400));
        if old && name.starts_with("browser-") {
            let _ = std::fs::remove_dir_all(e.path());
        } else if old && name.starts_with("cookies-") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Browseren skriver selv i en fil, hvor den lytter.
fn connect(home: &Path) -> Option<Socket> {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(12) {
        if let Ok(s) = std::fs::read_to_string(home.join("DevToolsActivePort"))
            && let Some((port, path)) = s.split_once('\n')
            && let Ok(port) = port.trim().parse()
            && let Some(s) = Socket::open(port, path.trim())
        {
            return Some(s);
        }
        thread::sleep(Duration::from_millis(60));
    }
    None
}

struct Session<'a> {
    s: Socket,
    link: &'a str,
    watch: &'a Watch,
    show: bool,
    main: Option<String>,
    /// Hver ramme på siden: (session, nummer).
    contexts: Vec<(String, u64)>,
    sent: HashMap<String, Vec<(String, String)>>,
    navigate: u64,
    cookies_id: u64,
    /// HLS-oversigter, der er ved at blive hentet, og dem, vi har bedt om indholdet af.
    lists: HashMap<String, String>,
    bodies: HashMap<u64, String>,
    /// Kvaliteter, lydspor og undertekster, der hører til en af videoerne.
    parts: HashSet<String>,
    loaded: Option<Instant>,
    newest: Instant,
    seen: HashSet<String>,
    maybe: Vec<Media>,
    /// Opslag på X, der ikke hører til samtalen.
    strangers: HashSet<String>,
    page: Page,
    error: Option<String>,
}

impl<'a> Session<'a> {
    fn new(s: Socket, link: &'a str, watch: &'a Watch, show: bool) -> Self {
        Self {
            s, link, watch, show, main: None, contexts: vec![], sent: HashMap::new(), navigate: 0, cookies_id: 0, lists: HashMap::new(), bodies: HashMap::new(), parts: HashSet::new(), loaded: None,
            newest: Instant::now(), seen: HashSet::new(), maybe: vec![], strangers: HashSet::new(), page: Page { url: link.into(), ..Default::default() }, error: None,
        }
    }

    fn run(mut self, stop: &Stop) -> Result<Page, String> {
        let begun = Instant::now();
        let mut probed = begun;
        let mut open = true;
        self.s.send(None, "Browser.setDownloadBehavior", json!({"behavior": "deny"}));
        self.s.send(None, "Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}));
        while !stop.stopped() && self.error.is_none() {
            match self.s.read() {
                Ok(Some(m)) => self.take(&m),
                Ok(None) => {}
                Err(()) => {
                    open = false; // brugeren har lukket vinduet
                    break;
                }
            }
            if probed.elapsed() > Duration::from_millis(900) {
                probed = Instant::now();
                self.tell();
                let on_x = if cfg!(test) { "true" } else { r"/^(mobile\.)?(x|twitter)\.com$/.test(location.hostname)" };
                let code = PROBE.replace("AUTO", if self.show { "false" } else { "true" }).replace("ONX", on_x);
                for (session, id) in self.contexts.clone() {
                    self.s.send(Some(&session), "Runtime.evaluate", json!({"expression": code, "contextId": id, "returnByValue": true, "userGesture": !self.show}));
                }
                self.cookies_id = self.s.send(None, "Storage.getCookies", json!({}));
            }
            if self.finished(begun) {
                break;
            }
        }
        if open {
            self.s.send(None, "Browser.close", json!({}));
        }
        if let Some(e) = self.error {
            return Err(e);
        }
        if self.page.media.is_empty() && self.page.embeds.is_empty() && self.page.posts.is_empty() {
            self.page.media = self.maybe;
        }
        self.page.media.retain(|m| !self.parts.contains(&m.url));
        self.page.posts.retain(|p| post_id(p).is_some_and(|id| !self.strangers.contains(id)));
        Ok(self.page)
    }

    /// Fortæller, hvor langt den skjulte browser er.
    fn tell(&self) {
        self.watch.say(&match (self.loaded, self.watch.found.load(Ordering::Relaxed)) {
            (None, 0) => format!("Opening {} in a hidden browser…", engine::host(self.link)),
            (Some(_), 0) => "The page is open. Waiting for a video to start…".into(),
            (_, 1) => "Found 1 video. Checking for more…".into(),
            (_, n) => format!("Found {n} videos. Checking for more…"),
        });
    }

    fn finished(&self, begun: Instant) -> bool {
        if self.show {
            return self.watch.finish.load(Ordering::Relaxed);
        }
        let any = !self.page.media.is_empty() || !self.page.embeds.is_empty() || !self.page.posts.is_empty();
        let since = self.loaded.map_or(Duration::ZERO, |l| l.elapsed());
        let quiet = self.newest.elapsed() > Duration::from_millis(3500);
        (any && quiet && (since > Duration::from_secs(4) || begun.elapsed() > Duration::from_secs(12)))
            || since > Duration::from_secs(14) && !any
            || begun.elapsed() > Duration::from_secs(28)
    }

    fn take(&mut self, m: &Value) {
        let session = m["sessionId"].as_str().unwrap_or("").to_string();
        let p = &m["params"];
        match m["method"].as_str().unwrap_or("") {
            "Target.attachedToTarget" => self.attached(p),
            "Target.detachedFromTarget" => {
                let gone = p["sessionId"].as_str().unwrap_or("");
                self.contexts.retain(|c| c.0 != gone);
            }
            "Runtime.executionContextCreated" if p["context"]["auxData"]["isDefault"] == true => {
                if let Some(id) = p["context"]["id"].as_u64() {
                    self.contexts.push((session, id));
                }
            }
            "Runtime.executionContextDestroyed" => self.contexts.retain(|c| !(c.0 == session && Some(c.1) == p["executionContextId"].as_u64())),
            "Runtime.executionContextsCleared" => self.contexts.retain(|c| c.0 != session),
            "Page.loadEventFired" if self.main.as_deref() == Some(&session) => {
                self.loaded.get_or_insert_with(Instant::now);
            }
            "Network.requestWillBeSent" => {
                // Kun det, serveren kan finde på at kræve. Cookies kommer med for sig.
                let keep = |k: &str| ["referer", "origin", "user-agent", "authorization"].contains(&k.to_lowercase().as_str());
                let h = p["request"]["headers"].as_object().into_iter().flatten();
                let h = h.filter(|(k, _)| keep(k)).filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect();
                self.sent.insert(format!("{session}{}", p["requestId"].as_str().unwrap_or("")), h);
            }
            "Network.responseReceived" => {
                let r = &p["response"];
                let (Some(url), mime) = (r["url"].as_str(), r["mimeType"].as_str().unwrap_or("")) else { return };
                if is_talk(url) {
                    self.lists.insert(format!("{session}{}", p["requestId"].as_str().unwrap_or("")), url.into());
                }
                if r["status"].as_u64().unwrap_or(0) < 400
                    && let Some(k) = kind(url, mime, p["type"].as_str().unwrap_or(""))
                {
                    let headers = self.sent.get(&format!("{session}{}", p["requestId"].as_str().unwrap_or(""))).cloned().unwrap_or_default();
                    if mime.to_lowercase().contains("mpegurl") || path_of(url).ends_with(".m3u8") {
                        self.lists.insert(format!("{session}{}", p["requestId"].as_str().unwrap_or("")), url.into());
                    }
                    self.add(url, headers, k);
                }
            }
            "Network.loadingFinished" => {
                let id = p["requestId"].as_str().unwrap_or("");
                if let Some(url) = self.lists.remove(&format!("{session}{id}")) {
                    let n = self.s.send(Some(&session), "Network.getResponseBody", json!({"requestId": id}));
                    self.bodies.insert(n, url);
                }
            }
            "" => self.answer(m),
            _ => {}
        }
    }

    fn attached(&mut self, p: &Value) {
        let (Some(session), target) = (p["sessionId"].as_str(), &p["targetInfo"]) else { return };
        let kind = target["type"].as_str().unwrap_or("");
        let extra = kind == "page" && self.main.is_some();
        if extra && !self.show {
            // En reklame, der åbner i et nyt vindue.
            self.s.send(None, "Target.closeTarget", json!({"targetId": target["targetId"]}));
            return;
        }
        if matches!(kind, "page" | "iframe") {
            for (method, params) in [
                ("Network.enable", json!({})),
                ("Page.enable", json!({})),
                ("Runtime.enable", json!({})),
                ("Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true})),
            ] {
                self.s.send(Some(session), method, params);
            }
        }
        self.s.send(Some(session), "Runtime.runIfWaitingForDebugger", json!({}));
        if kind == "page" && self.main.is_none() {
            self.main = Some(session.into());
            self.navigate = self.s.send(Some(session), "Page.navigate", json!({"url": self.link}));
        }
    }

    /// Svar på en kommando.
    fn answer(&mut self, m: &Value) {
        let (id, r) = (m["id"].as_u64().unwrap_or(0), &m["result"]);
        if id == self.navigate {
            // I et synligt vindue kan brugeren selv prøve igen.
            if let Some(e) = r["errorText"].as_str().filter(|e| !self.show && *e != "net::ERR_ABORTED") {
                self.error = Some(format!("The page could not be opened ({}).", e.trim_start_matches("net::")));
            }
        } else if let Some(url) = self.bodies.remove(&id) {
            let body = r["body"].as_str().unwrap_or("");
            let body = if r["base64Encoded"] == true { unbase64(body) } else { body.into() };
            if is_talk(&url) {
                self.talked(&body);
            } else {
                self.parts.extend(parts_of(&url, &body));
            }
            self.count();
        } else if id == self.cookies_id {
            if let Some(all) = r["cookies"].as_array() {
                let text = |c: &Value, k: &str| c[k].as_str().unwrap_or("").to_string();
                self.page.cookies = all.iter().map(|c| Cookie {
                    domain: text(c, "domain"), path: text(c, "path"), name: text(c, "name"), value: text(c, "value"),
                    secure: c["secure"] == true, expires: c["expires"].as_f64().unwrap_or(0.0).max(0.0) as i64,
                }).collect();
            }
        } else if let Some(v) = r["result"]["value"].as_str().and_then(|s| serde_json::from_str::<Value>(s).ok()) {
            self.probed(&v, m["sessionId"].as_str());
        }
    }

    /// X har hentet en side af samtalen.
    fn talked(&mut self, body: &str) {
        let Some(main) = post_id(&self.page.url).or(post_id(self.link)).map(String::from) else { return };
        let (videos, others) = talk(&serde_json::from_str(body).unwrap_or_default(), &main);
        self.strangers.extend(others);
        for id in videos {
            self.post(&format!("https://x.com/i/status/{id}"));
        }
    }

    fn post(&mut self, link: &str) {
        let Some(id) = post_id(link) else { return };
        if self.page.posts.len() < 60 && self.seen.insert(format!("post {id}")) {
            self.page.posts.push(link.into());
            self.news();
        }
    }

    fn probed(&mut self, v: &Value, session: Option<&str>) {
        let here = v["url"].as_str().unwrap_or("").to_string();
        if v["top"] == true && session == self.main.as_deref() && engine::is_link(&here) {
            self.page.url = here.clone();
            self.page.title = v["title"].as_str().unwrap_or("").trim().to_string();
        }
        let links = |k: &str| -> Vec<String> { v[k].as_array().into_iter().flatten().filter_map(|u| u.as_str()).filter(|u| engine::is_link(u)).map(String::from).collect() };
        let from = vec![("Referer".to_string(), here)];
        for u in links("sure") {
            self.add(&u, from.clone(), Kind::Sure);
        }
        for u in links("maybe") {
            self.add(&u, from.clone(), Kind::Maybe);
        }
        for u in links("posts") {
            self.post(&u);
        }
        for u in links("frames").into_iter().filter(|u| is_embed(u)) {
            if self.page.embeds.len() < 20 && self.seen.insert(u.clone()) {
                self.page.embeds.push(u);
                self.news();
            }
        }
    }

    fn add(&mut self, url: &str, headers: Vec<(String, String)>, k: Kind) {
        // Den samme adresse kan først være set i sidens tekst og siden blive afspillet.
        if k == Kind::Sure && self.page.media.len() < 60 && self.seen.insert(url.into()) {
            self.page.media.push(Media { url: url.into(), headers });
            self.news();
        } else if k == Kind::Maybe && self.maybe.len() < 20 && !self.maybe.iter().any(|m| m.url == url) {
            self.maybe.push(Media { url: url.into(), headers });
        }
    }

    fn news(&mut self) {
        self.newest = Instant::now();
        self.count();
    }

    /// Det, brugeren får at vide undervejs: hele videoer, ikke deres kvaliteter.
    fn count(&self) {
        let posts = self.page.posts.iter().filter(|p| post_id(p).is_some_and(|id| !self.strangers.contains(id))).count();
        let whole = self.page.media.iter().filter(|m| !self.parts.contains(&m.url)).count();
        self.watch.found.store(if posts > 0 { posts } else { whole + self.page.embeds.len() }, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hvad_er_en_video() {
        assert_eq!(kind("https://a.example/x/master.m3u8?t=1", "text/plain", "XHR"), Some(Kind::Sure));
        assert_eq!(kind("https://a.example/afspil?id=1", "application/vnd.apple.mpegurl", "Fetch"), Some(Kind::Sure));
        assert_eq!(kind("https://a.example/afspil?id=1", "video/mp4", "Media"), Some(Kind::Sure));
        assert_eq!(kind("https://a.example/del1.mp4", "video/mp4", "Fetch"), Some(Kind::Maybe));
        for (u, m) in [("https://a.example/1.ts", "video/mp2t"), ("https://a.example/1.m4s", "video/mp4"), ("blob:https://a.example/1", "video/mp4"), ("https://a.example/a.js", "text/javascript")] {
            assert_eq!(kind(u, m, "Fetch"), None, "{u}");
        }
        assert!(is_embed("https://www.youtube.com/embed/abc") && !is_embed("https://ads.example/?u=youtube.com/embed/"));
    }

    #[test]
    fn kvaliteter_hoerer_til_videoen() {
        let top = "#EXTM3U\n#EXT-X-MEDIA:TYPE=SUBTITLES,URI=\"../sub/a.m3u8\",NAME=\"da\"\r\n#EXT-X-STREAM-INF:BANDWIDTH=1\r\nv0.m3u8?s=1\n#EXT-X-STREAM-INF:BANDWIDTH=2\n/x/v1.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=3\nhttps://b.example/v2.m3u8?e=a/b\n";
        let want = ["https://a.example/f/sub/a.m3u8", "https://a.example/f/g/v0.m3u8?s=1", "https://a.example/x/v1.m3u8", "https://b.example/v2.m3u8?e=a/b"];
        assert_eq!(parts_of("https://a.example/f/g/m.m3u8?t=x/y", top), want);
        assert!(parts_of("https://a.example/v0.m3u8", "#EXTM3U\n#EXTINF:2,\n1.ts\n").is_empty());
    }

    #[test]
    fn samtalen_paa_x() {
        let tweet = |id: &str, of: &str, kind: &str| json!({"rest_id": id, "legacy": {"id_str": id, "conversation_id_str": of, "extended_entities": {"media": [{"type": kind}]}}});
        let body = json!({"data": {"entries": [
            {"a": tweet("1", "1", "video")}, {"b": [tweet("2", "1", "photo"), tweet("3", "1", "video")]}, {"c": tweet("4", "1", "animated_gif")},
            {"reklame": tweet("9", "9", "video")}, {"legacy": {"id_str": "5", "conversation_id_str": "1"}}]}});
        assert_eq!(talk(&body, "1"), (vec!["1".into(), "3".into(), "4".into()], vec!["9".to_string()]));
        assert_eq!(talk(&body, "3").0.len(), 3); // også når linket er til et af svarene
        assert_eq!((post_id("https://x.com/a/status/12?s=20"), post_id("https://x.com/a/status/"), post_id("https://x.com/a")), (Some("12"), None, None));
        assert!(is_talk("https://x.com/i/api/graphql/aBc/TweetDetail?variables=1") && !is_talk("https://x.com/i/api/graphql/aBc/Likes?x=/TweetDetail"));
    }

    #[test]
    fn base64() {
        assert_eq!((unbase64("I0VYVE0zVQo="), unbase64("w6bDuA=="), unbase64("Pz8/Pn4+")), ("#EXTM3U\n".into(), "æø".into(), "???>~>".into()));
    }

    #[test]
    fn beskeder_laeses_i_stumper() {
        let mut long = vec![0x81, 126, 1, 0];
        long.extend([b'x'; 256]);
        let mut b = long[..100].to_vec();
        assert!(take_frame(&mut b).is_none() && b.len() == 100);
        b.extend(&long[100..]);
        b.extend([0x89, 1, b'p', 0x81]);
        assert_eq!(take_frame(&mut b).map(|f| (f.0, f.1, f.2.len())), Some((true, 1, 256)));
        assert_eq!(take_frame(&mut b), Some((true, 9, vec![b'p'])));
        assert!(take_frame(&mut b).is_none());
    }
}
