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
