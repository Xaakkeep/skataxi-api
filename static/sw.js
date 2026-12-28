self.addEventListener("install", () => {
  self.skipWaiting();
});

self.addEventListener("activate", (event) => {
  event.waitUntil(self.clients.claim());
});

// Пропускаем все запросы напрямую в сеть, чтобы расписание и API никогда не зависали в старом кэше
self.addEventListener("fetch", (event) => {
  event.respondWith(fetch(event.request));
});

// === Web Push ===
self.addEventListener("push", (event) => {
  let data = {};
  try {
    data = event.data ? event.data.json() : {};
  } catch (_) {
    data = { title: "SKA Taxi", body: event.data ? event.data.text() : "" };
  }

  const title = data.title || "SKA Taxi";
  const options = {
    body: data.body || "",
    icon: "/icon.svg",
    badge: "/icon.svg",
    data: { url: data.url || "/" },
    vibrate: [120, 60, 120],
    requireInteraction: false
  };

  event.waitUntil(self.registration.showNotification(title, options));
});

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const targetUrl = (event.notification.data && event.notification.data.url) || "/";

  event.waitUntil(
    clients.matchAll({ type: "window", includeUncontrolled: true }).then((list) => {
      for (const c of list) {
        if ("focus" in c) {
          c.focus();
          return;
        }
      }
      return clients.openWindow(targetUrl);
    })
  );
});