import functools, http.server, subprocess, sys, time
from pathlib import Path
site = Path(sys.argv[1]); site.mkdir(parents=True, exist_ok=True)
ff = lambda *a: subprocess.run(["ffmpeg", "-y", "-loglevel", "error", *a], check=True, cwd=site)
def src(v, d): return ["-f", "lavfi", "-i", f"{v}=s=640x360:r=25:d={d}", "-f", "lavfi", "-i", f"sine=d={d}"]
for name, v, d in (("a", "testsrc2", 8), ("b", "smptebars", 14), ("lyd", "testsrc", 5)):
    ff(*src(v, d), "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac", "-shortest", "-movflags", "+faststart", f"{name}.mp4")
for n, v in (("a.jpg", "testsrc2"), ("b.jpg", "smptebars"), ("billede.jpg", "testsrc")):
    ff("-f", "lavfi", "-i", f"{v}=s=640x360", "-frames:v", "1", n)
ff(*src("testsrc2", 6), "-map", "0:v", "-map", "0:v", "-map", "1:a", "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac", "-s:v:0", "1280x720", "-s:v:1", "640x360", "-adaptation_sets", "id=0,streams=v id=1,streams=a", "-f", "dash", "dash.mpd")
ff("-f", "lavfi", "-i", "color=black:s=640x360:r=24:d=8", "-f", "lavfi", "-i", "sine=d=8", "-vf", "drawbox=t=fill:color=white:enable='gte(t,4)'", "-af", "volume=0:enable='lt(t,4)'", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "aac", "-movflags", "+faststart", "synk.mp4")
vid = lambda n: f"<video src='{n}.mp4' poster='{n}.jpg'></video>"
(site / "album.html").write_text("<title>Ferie på Bornholm</title>" + vid("a") * 2 + vid("b") * 2, encoding="utf-8")
import shutil
for i in range(10):
    shutil.copy(site / ("a.mp4" if i % 2 else "b.mp4"), site / f"v{i}.mp4")
    ff("-f", "lavfi", "-i", f"testsrc2=s=640x360,hue=h={i * 36}", "-frames:v", "1", f"v{i}.jpg")
(site / "ti.html").write_text("<title>Ferie på Bornholm</title>" + "".join(vid(f"v{i}") for i in range(10)), encoding="utf-8")
(site / "en.html").write_text("<title>Kun en video</title>" + vid("b"), encoding="utf-8")
for who, n, v in (("anna", 11, "a"), ("bo", 12, "b"), ("carl", 13, None)):
    d = site / who / "status" / str(n); d.mkdir(parents=True, exist_ok=True)
    (d / "index.html").write_text(f"<meta charset=utf-8><title>{who.capitalize()} svarer</title>" + (vid("/" + v) if v else "Ingen video"), encoding="utf-8")
b64 = lambda t: __import__("base64").b64encode(t.encode()).decode()
(site / "opslag.html").write_text("<meta charset=utf-8><title>Opslag</title><body><script>document.body.innerHTML=atob('" + b64("".join(f"<article><a href='/{who}/status/{n}'>{who}</a><a href='/{who}/status/{n}/video/1'>x</a>{vid('/' + v) if v else 'tekst'}</article>" for who, n, v in (("anna", 11, "a"), ("bo", 12, "b"), ("carl", 13, None)))) + "')</script>", encoding="utf-8")
lk = site / "laas"; lk.mkdir(exist_ok=True)
ff(*src("testsrc2", 8), "-map", "0:v", "-map", "1:a", "-map", "0:v", "-map", "1:a", "-c:v", "libx264", "-preset", "ultrafast", "-g", "50", "-c:a", "aac", "-s:v:0", "1280x720", "-s:v:1", "640x360", "-f", "hls", "-hls_time", "2", "-hls_playlist_type", "vod", "-var_stream_map", "v:0,a:0 v:1,a:1", "-master_pl_name", "m.m3u8", "-hls_segment_filename", "laas/s%v_%d.ts", "laas/v%v.m3u8")
for n in "ab": shutil.copy(site / f"{n}.mp4", lk / f"{n}.mp4")
for l, t in (("da", "Hej"), ("en", "Hello")):
    (site / f"{l}.vtt").write_text(f"WEBVTT\n\n00:01.000 --> 00:04.000\n{t}\n")
    (site / f"{l}.m3u8").write_text(f"#EXTM3U\n#EXT-X-TARGETDURATION:8\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXTINF:8,\n{l}.vtt\n#EXT-X-ENDLIST\n")
ff("-i", "a.mp4", "-c", "copy", "-f", "hls", "-hls_time", "2", "-hls_playlist_type", "vod", "t.m3u8")
(site / "tekst.m3u8").write_text("#EXTM3U\n" + "".join(f'#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID="s",NAME="{l}",LANGUAGE="{l}",URI="{l}.m3u8"\n' for l in ("da", "en")) + '#EXT-X-STREAM-INF:BANDWIDTH=900000,RESOLUTION=640x360,CODECS="avc1.42c01e,mp4a.40.2",SUBTITLES="s"\nt.m3u8\n')
(site / "klik.html").write_text("<meta charset=utf-8><title>50% klik: på/af</title><video></video><button class='big-play-button' style='width:90px;height:60px'>x</button><script>document.cookie='adgang=ja';document.querySelector('button').onclick=async()=>{const m=atob('" + b64("/laas/m.m3u8?t=1") + "');const t=await(await fetch(m)).text();for(const l of t.split('\\n'))if(l&&l[0]!='#')await fetch(new URL(l,new URL(m,location)))}</script>", encoding="utf-8")
k = (site / "klik.html").read_text(encoding="utf-8"); (site / "klik2.html").write_text(k.replace("document.cookie='adgang=ja';", "").replace(b64("/laas/m.m3u8?t=1"), b64("/fri/m.m3u8?t=1")), encoding="utf-8")
(site / "script.html").write_text("<title>Script</title><script>document.cookie='adgang=ja';setTimeout(()=>{for(const u of ['" + b64("/laas/a.mp4") + "','" + b64("/laas/b.mp4") + "']){const v=document.createElement('video');v.src=atob(u);v.preload='none';document.body.append(v)}},900)</script><body>", encoding="utf-8")
(site / "ramme.html").write_text("<title>Ramme</title><body><script>setTimeout(()=>{const f=document.createElement('iframe');f.src=atob('" + b64("http://localhost:8791/klik2.html") + "');document.body.append(f)},500)</script>", encoding="utf-8")
(site / "tom.html").write_text("<title>intet</title>hej")
class H(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        try:
            if self.path.startswith("/fri/"):
                if "localhost:8791" not in (self.headers.get("Referer") or ""): return self.send_error(403)
                self.path = "/laas/" + self.path[5:]
            elif self.path.startswith("/laas/") and not ("adgang=ja" in (self.headers.get("Cookie") or "") and ".html" in (self.headers.get("Referer") or "")): return self.send_error(403)
            self.path = self.path.split("?")[0]
            r = self.headers.get("Range"); f = site / self.path.lstrip("/")
            if r and f.is_file():
                a, b = r.split("=")[1].split("-"); d = f.read_bytes(); a = int(a); b = min(int(b or len(d)), len(d) - 1)
                self.send_response(206); self.send_header("Content-Type", self.guess_type(str(f))); self.send_header("Accept-Ranges", "bytes")
                self.send_header("Content-Range", f"bytes {a}-{b}/{len(d)}"); self.send_header("Content-Length", str(b - a + 1)); self.end_headers()
                self.wfile.write(d[a:b + 1]); return
            if not self.path.startswith("/slow"): return super().do_GET()
            self.send_response(200); self.send_header("Content-Type", "video/mp4"); self.send_header("Content-Length", "9000000"); self.end_headers()
            for _ in range(450): self.wfile.write(b"0" * 20000); time.sleep(.1)
        except OSError: pass
print("klar", flush=True)
http.server.ThreadingHTTPServer(("127.0.0.1", 8791), functools.partial(H, directory=str(site))).serve_forever()
