// Sends a link to Videohenter on this computer. Nothing is sent anywhere else.
const HOST = 'com.videohenter.app';
const TITLE = 'Find videos with Videohenter';

function show(tabId, text, color, title) {
  if (tabId === undefined || tabId < 0) return;
  chrome.action.setBadgeBackgroundColor({ tabId, color });
  chrome.action.setBadgeText({ tabId, text });
  chrome.action.setTitle({ tabId, title });
}

async function send(url, tabId) {
  if (!/^https?:\/\//i.test(url || '')) {
    show(tabId, '!', '#ffb84d', 'Videohenter only works on web pages.');
    return false;
  }
  try {
    const answer = await chrome.runtime.sendNativeMessage(HOST, { url });
    if (!answer || !answer.ok) throw new Error('refused');
    show(tabId, '✓', '#f04896', TITLE);
    setTimeout(() => chrome.action.setBadgeText({ tabId, text: '' }).catch(() => {}), 2500);
    return true;
  } catch {
    show(tabId, '!', '#ff6363', 'Videohenter was not found. Open it, go to Settings, and press "Set up" under Browser button.');
    return false;
  }
}

chrome.action.onClicked.addListener((tab) => send(tab.url, tab.id));

chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.removeAll(() => {
    chrome.contextMenus.create({ id: 'link', title: 'Find videos on this link with Videohenter', contexts: ['link'] });
    chrome.contextMenus.create({ id: 'page', title: TITLE, contexts: ['page', 'video'] });
  });
});

chrome.contextMenus.onClicked.addListener((info, tab) => {
  send(info.menuItemId === 'link' ? info.linkUrl : info.pageUrl, tab ? tab.id : undefined);
});
