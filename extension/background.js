// Sends a link to VideoHunter on this computer. Nothing is sent anywhere else.
const HOST = 'com.videohenter.app';
const TITLE = 'Find videos with VideoHunter';

function show(tabId, text, color, title) {
  if (tabId === undefined || tabId < 0) return;
  chrome.action.setBadgeBackgroundColor({ tabId, color });
  chrome.action.setBadgeText({ tabId, text });
  chrome.action.setTitle({ tabId, title });
}

// VideoHunter needs the version to notice when the browser still runs an old copy of these files.
function tell(message) {
  return chrome.runtime.sendNativeMessage(HOST, { ...message, version: chrome.runtime.getManifest().version });
}

async function send(url, tabId) {
  if (!/^https?:\/\//i.test(url || '')) {
    show(tabId, '!', '#ffb84d', 'VideoHunter only works on web pages.');
    return false;
  }
  try {
    const answer = await tell({ url });
    if (!answer || !answer.ok) throw new Error('refused');
    remember(answer);
    show(tabId, '✓', '#f04896', TITLE);
    setTimeout(() => chrome.action.setBadgeText({ tabId, text: '' }).catch(() => {}), 2500);
    return true;
  } catch {
    show(tabId, '!', '#ff6363', 'VideoHunter was not found. Open it, go to Settings, and press "Set up" under Browser button.');
    return false;
  }
}

chrome.action.onClicked.addListener((tab) => send(tab.url, tab.id));

chrome.runtime.onInstalled.addListener(() => {
  watchOpenTabs();
  tell({ auto: true }).then(remember, () => {});
  chrome.contextMenus.removeAll(() => {
    chrome.contextMenus.create({ id: 'link', title: 'Find videos on this link with VideoHunter', contexts: ['link'] });
    chrome.contextMenus.create({ id: 'page', title: TITLE, contexts: ['page', 'video'] });
  });
});

chrome.contextMenus.onClicked.addListener((info, tab) => {
  send(info.menuItemId === 'link' ? info.linkUrl : info.pageUrl, tab ? tab.id : undefined);
});

// ------------------------------------------------------------ automatic: the videos you watch

// The page a video belongs to, without tracking. Empty for front pages and feeds, where the
// address doesn't say which video it is.
function videoPage(link) {
  let u;
  try { u = new URL(link); } catch { return ''; }
  if (!/^https?:$/.test(u.protocol)) return '';
  const site = u.hostname.replace(/^(www|m|mobile|music)\./, '');
  const pick = (pattern) => (u.pathname.match(pattern) || [''])[0];
  const on = (path) => (path ? u.origin + path : '');
  switch (site) {
    case 'youtube.com': {
      const id = u.pathname === '/watch' && u.searchParams.get('v');
      return id ? 'https://www.youtube.com/watch?v=' + encodeURIComponent(id) : on(pick(/^\/(shorts|live)\/[\w-]+/));
    }
    case 'x.com':
    case 'twitter.com':
      return on(pick(/^\/\w+\/status\/\d+/));
    case 'tiktok.com':
      return on(pick(/^\/@[^/]+\/video\/\d+/));
    case 'instagram.com':
      return on(pick(/^\/([\w.]+\/)?(p|reel|reels|tv)\/[\w-]+/));
  }
  u.hash = '';
  return u.pathname === '/' && !u.search ? '' : u.href;
}

// VideoHunter's own settings decide. The answer is kept, so it isn't asked for every video.
async function remember(answer) {
  await chrome.storage.local.set({ auto: answer.auto === true, asked: Date.now() });
  // VideoHunter was updated and has written newer files: load them, but only try once.
  const { tried } = await chrome.storage.local.get({ tried: '' });
  if (answer.extension && answer.extension !== chrome.runtime.getManifest().version && answer.extension !== tried) {
    await chrome.storage.local.set({ tried: answer.extension });
    setTimeout(() => chrome.runtime.reload(), 500);
  }
}

// The browser only adds watch.js to pages opened from now on. The ones already open need it too.
async function watchOpenTabs() {
  for (const tab of await chrome.tabs.query({ url: ['http://*/*', 'https://*/*'] })) {
    chrome.scripting.executeScript({ target: { tabId: tab.id, allFrames: true }, files: ['watch.js'] }).catch(() => {});
  }
}

// Gives whether the video is dealt with. If not, the page tries again later.
async function seen(url, tab) {
  if (!url || !tab || tab.incognito) return true;
  const { auto, asked } = await chrome.storage.local.get({ auto: false, asked: 0 });
  if (!auto && Date.now() - asked < 20000) return false;
  try {
    // Set to manual, as far as we know: ask first, without saying which page it is.
    if (!auto) {
      const now = await tell({ auto: true });
      await remember(now);
      if (!now.auto) return false;
    }
    const answer = await tell({ url, auto: true });
    await remember(answer);
    if (answer.ok) {
      show(tab.id, '✓', '#f04896', TITLE);
      setTimeout(() => chrome.action.setBadgeText({ tabId: tab.id, text: '' }).catch(() => {}), 2500);
    }
    return answer.ok;
  } catch {
    await remember({});
    return false;
  }
}

chrome.runtime.onMessage.addListener((m, from, reply) => {
  if (!m || !m.seen) return false;
  // A player inside another page: it is the page around it that counts.
  seen(videoPage(m.top ? m.seen : from.tab && from.tab.url), from.tab).then((done) => reply({ done }), () => reply({ done: false }));
  return true; // the answer comes later
});
