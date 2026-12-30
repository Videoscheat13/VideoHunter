//! Listen over det, der er hentet. Ligger kun på denne pc, med én linje for hver video.

use crate::link;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub title: String,
    pub file: PathBuf,
    /// Siden, videoen blev fundet på.
    pub page: String,
    pub quality: String,
    /// "2026-12-30 14:05"
    pub when: String,
}

/// Nyeste først.
#[derive(Clone, Default)]
pub struct History(Arc<Mutex<Vec<Entry>>>);

const KEEP: usize = 1000;

fn path() -> PathBuf {
    link::home().join("history.jsonl")
}

impl History {
    pub fn load() -> Self {
        let text = fs::read(path()).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let mut all: Vec<Entry> = text.lines().filter_map(read).collect();
        if all.len() > KEEP * 2 {
            all.drain(..all.len() - KEEP);
            let _ = fs::write(path(), all.iter().map(line).collect::<String>());
        }
        all.reverse();
        all.truncate(KEEP);
        Self(Arc::new(Mutex::new(all)))
    }
    pub fn add(&self, e: Entry) {
        let _ = fs::create_dir_all(link::home());
        if let Ok(mut f) = OpenOptions::new().append(true).create(true).open(path()) {
            let _ = f.write_all(line(&e).as_bytes());
        }
        self.0.lock().unwrap().insert(0, e);
    }
    pub fn all(&self) -> Vec<Entry> {
        self.0.lock().unwrap().clone()
    }
    /// Sletter kun listen, ikke videoerne.
    pub fn clear(&self) {
        self.0.lock().unwrap().clear();
        let _ = fs::remove_file(path());
    }
}

fn line(e: &Entry) -> String {
    format!("{}\n", serde_json::json!({"title": e.title, "file": e.file, "page": e.page, "quality": e.quality, "when": e.when}))
}

fn read(l: &str) -> Option<Entry> {
    let v: serde_json::Value = serde_json::from_str(l).ok()?;
    let s = |k: &str| v[k].as_str().map(String::from);
    Some(Entry { title: s("title")?, file: s("file")?.into(), page: s("page")?, quality: s("quality").unwrap_or_default(), when: s("when").unwrap_or_default() })
}

/// Klokken på pc'en lige nu.
pub fn now() -> String {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLocalTime(time: *mut [u16; 8]);
    }
    let mut t = [0u16; 8];
    // SAFETY: SYSTEMTIME er otte u16: år, måned, ugedag, dag, time, minut, sekund, millisekund.
    unsafe { GetLocalTime(&mut t) };
    format!("{}-{:02}-{:02} {:02}:{:02}", t[0], t[1], t[3], t[4], t[5])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linjer_kan_laeses_igen() {
        let e = Entry { title: "Æ \"x\"\n2".into(), file: r"C:\v\å.mp4".into(), page: "https://a.example/?a=1".into(), quality: "720".into(), when: now() };
        assert_eq!(line(&e).matches('\n').count(), 1);
        assert_eq!(read(line(&e).trim()), Some(e));
        assert!(read("{\"title\":1}").is_none() && read("ødelagt").is_none());
        assert!(now().starts_with("20") && now().len() == 16);
    }
}
