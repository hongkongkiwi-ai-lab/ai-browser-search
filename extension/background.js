const QROUTE_BASE = "http://127.0.0.1:4190";

async function openLastQueryInspector() {
  try {
    const res = await fetch(`${QROUTE_BASE}/api/history?limit=1`);
    const data = await res.json();
    const last = data.items && data.items[0];
    if (last && !last.privacy_blocked && last.query) {
      const url = `${QROUTE_BASE}/?inspect=${encodeURIComponent(last.query)}`;
      chrome.tabs.create({ url });
      return;
    }
  } catch {
    // Fall back to opening the Inspector root if daemon isn't reachable
  }
  chrome.tabs.create({ url: QROUTE_BASE });
}

chrome.commands.onCommand.addListener((command) => {
  if (command === "correct-last-route") {
    openLastQueryInspector();
  }
});

chrome.action?.onClicked?.addListener(() => {
  openLastQueryInspector();
});
