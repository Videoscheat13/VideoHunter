// Notices the video you are watching and tells the background script which page it is on.
// It reads nothing else on the page. Whether a link is sent at all is decided in VideoHunter's settings.
(() => {
  const SECONDS = 2; // short stops while scrolling don't count
  const RETRY = 30; // VideoHunter was closed or set to manual: try again while the video plays
  const AGAIN = 30; // coming back to a video after this long counts as watching it again
  const videos = new Map(); // link -> { ms, last, sent }

  // In a feed, each video has its own post with its own link.
  function post(video) {
    const box = video.closest('article');
    if (!box) return '';
    const links = 'a[href*="/status/"], a[href*="/p/"], a[href*="/reel/"]';
    const link = box.querySelector('a[href*="/status/"]:has(time)') || box.querySelector(links);
    return link ? link.href : '';
  }

  function real(video) {
    const { width, height } = video.getBoundingClientRect();
    // Small, silent loops are decoration, and so are GIFs.
    const loop = video.loop && video.muted && !video.controls;
    return width >= 200 && height >= 110 && !video.paused && !(loop && (video.duration < 20 || /tweet_video\//.test(video.currentSrc)));
  }

  document.addEventListener('timeupdate', (e) => {
    const t = Date.now();
    if (!(e.target instanceof HTMLVideoElement) || !real(e.target)) return;
    const link = post(e.target) || location.href;
    let v = videos.get(link);
    if (!v || t - v.last > AGAIN * 1000) videos.set(link, v = { ms: 0, last: t, sent: false });
    v.ms += Math.min(t - v.last, 1000);
    v.last = t;
    if (v.ms < SECONDS * 1000 || v.sent) return;
    v.sent = true;
    const later = () => { v.sent = false; v.ms = (SECONDS - RETRY) * 1000; };
    // After an update of the extension, this old copy can no longer reach it.
    try { chrome.runtime.sendMessage({ seen: link, top: window === window.top }).then((r) => { if (!r || !r.done) later(); }, later); } catch {}
  }, true);
})();
