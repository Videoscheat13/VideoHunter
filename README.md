# VideoHunter

VideoHunter is a Windows program that finds the videos on a web page and downloads the ones you pick. Paste a link, press **Find videos**, look at the previews, and save what you want.

## Get started

1. Install the two tools VideoHunter uses:

   ```powershell
   winget install --id yt-dlp.yt-dlp -e
   winget install --id Gyan.FFmpeg -e
   ```

2. Download **VideoHunter.exe** from this repository's Releases page and run it. It is one file, and there is nothing to install.

The exe isn't code-signed, so Windows may say "Windows protected your PC" the first time. Click **More info**, then **Run anyway**.

## What it does

- **Pick before you download**: nothing is downloaded until you choose it. Click a picture to watch the video first.
- **Most sites**: yt-dlp is tried first. If it finds nothing, a hidden Chrome or Edge opens the page and looks for the video there.
- **Open in browser**: for pages where you have to log in or press play yourself. The browser profile is temporary and is deleted afterwards.
- **Videos in comments on X**: press **Open in browser**, log in, and scroll through the comments. Every comment with a video ends up in the list.
- **Several links at once**: paste a whole list.
- **Search in the list**: a channel can have hundreds of videos. Type a few words to see only the titles that have them.
- **Queue**: videos are downloaded one at a time. Add more while one is downloading, and they wait in line.
- **Preview with sound**: watch a video before you save it, and turn the sound on or off.
- **Clips**: mark a start and an end in the preview and save only that part.
- **Quality**: Best, 4K, 1440p, 1080p, 720p, 480p, 360p, or sound only as MP3, M4A or WAV.
- **Louder sound**: quiet videos and music are turned up without crackling. Turn it off under **Settings → Sound**.
- **Subtitles**: Danish, English, both or all, saved inside the video file when the site has them.
- **History**: a list of what you have downloaded, kept only on your PC.
- **Browser button**: an extension for Chrome, Edge, Helium and similar browsers that sends the page you are on to VideoHunter, which starts looking right away. Set it to **Automatic** to add every video you watch in the browser to the list, newest first, while VideoHunter is open. Set it up under **Settings → Browser button**. The extension asks to read web pages, because it has to notice when a video plays. It only passes the link on to VideoHunter on your PC, which then looks the video up.
- **Updates itself**: when it opens, VideoHunter asks GitHub for a newer version, checks the file's SHA-256, and installs it for the next start. Turn it off under **Settings → VideoHunter**.

VideoHunter doesn't get around payment or copy protection (DRM). If a site only gives out a short preview, the video is marked **Preview only**. Download only what you have the right to.

## Build it yourself

You need Rust with the `x86_64-pc-windows-gnu` toolchain, and MinGW-w64:

```powershell
winget install --id BrechtSanders.WinLibs.POSIX.UCRT -e
.\build.ps1
```

This puts `VideoHunter.exe` in the folder above the source code. Use `-Out` to pick another place.

## Tests

`.\build.ps1 -Test` runs the quick tests. The rest are marked `ignored`, because they need yt-dlp, ffmpeg, Chrome or Edge, and the local test site in `tests-site/server.py` (Python).

For those, run `python tests-site/server.py <empty folder>`, set `VH_TEST=http://127.0.0.1:8791` and `VH_OUT=<another empty folder>`, and use `cargo test --release -- --include-ignored --test-threads=1`.

## The code

| File | What it holds |
|---|---|
| `src/main.rs` | The window and its pages |
| `src/engine.rs` | Looking up and downloading with yt-dlp and ffmpeg |
| `src/sniff.rs` | Finding videos through a hidden or visible browser |
| `src/link.rs` | The connection to the browser button |
| `src/renew.rs` | Updating VideoHunter itself |
| `src/history.rs` | The download history |
| `extension/` | The browser button itself |
