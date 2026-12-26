// Shows what the server sends while no page is in view, and opens what it is about when it is pressed. It keeps nothing and
// answers for no request. What is sent is in `src/web/state/notices.rs`.

self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", (event) => event.waitUntil(self.clients.claim()));

self.addEventListener("push", (event) => {
  const { title, body, tag, href } = event.data.json();
  const shown = { body, tag, renotify: true, icon: "/assets/icon-192.png", data: { href } };
  event.waitUntil(self.registration.showNotification(title, shown));
});

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const href = new URL(event.notification.data.href, self.location.origin).href;
  // A page at another address is left as it is: something may be half written there.
  const open = async () => {
    const pages = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
    const page = pages.find((page) => page.url === href);
    return page ? page.focus() : self.clients.openWindow(href);
  };
  event.waitUntil(open());
});
