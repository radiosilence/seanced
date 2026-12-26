// Has this browser be sent notifications, or no longer, for the buttons with `data-push` in the settings. Only the browser
// can ask a person whether it may, and says where it is to be reached.

const { content: key, dataset } = document.querySelector("meta[name=push-key]");
const RENEWED = "push-renewed-for";

const bytes = (base64) =>
  Uint8Array.from(atob(base64.replaceAll("-", "+").replaceAll("_", "/")), (c) => c.charCodeAt(0));
const isSame = (a, b) => a.length === b.length && a.every((byte, i) => byte === b[i]);

/** Why it cannot be, or nothing. */
function refusal() {
  if (!isSecureContext) return "Notifications need séanced to be opened over HTTPS.";
  if ("serviceWorker" in navigator && "PushManager" in window && "Notification" in window) return;
  const isApple = /iPhone|iPad/.test(navigator.userAgent) || navigator.standalone === false;
  return isApple
    ? "Add séanced to the Home Screen first, and turn them on there."
    : "This browser takes no notifications.";
}

async function post(address, fields) {
  const body = new URLSearchParams(fields);
  // Answered with a redirect to the settings, which an open page of them shows without following it.
  const answer = await fetch(address, { method: "POST", body, redirect: "manual" });
  if (answer.status === 401) throw new Error("You are signed out. Load the page again to sign in.");
  if (answer.type !== "opaqueredirect" && !answer.ok) throw new Error(await answer.text());
}

async function subscribe(worker) {
  let subscription = await worker.pushManager.getSubscription();
  const theirs = subscription?.options.applicationServerKey;
  if (theirs && !isSame(new Uint8Array(theirs), bytes(key))) {
    await subscription.unsubscribe();
    subscription = null;
  }
  subscription ??= await worker.pushManager.subscribe({
    userVisibleOnly: true,
    applicationServerKey: bytes(key),
  });
  const { endpoint, keys } = subscription.toJSON();
  await post("/settings/push", { endpoint, p256dh: keys.p256dh, auth: keys.auth });
  sessionStorage.setItem(RENEWED, dataset.browser);
}

async function turnOn() {
  const why = refusal();
  if (why) throw new Error(why);
  if ((await Notification.requestPermission()) !== "granted") {
    throw new Error("This browser does not allow séanced notifications. Its settings for this site do.");
  }
  await navigator.serviceWorker.register("/sw.js");
  await subscribe(await navigator.serviceWorker.ready);
}

async function turnOff() {
  const worker = await navigator.serviceWorker?.getRegistration();
  await (await worker?.pushManager.getSubscription())?.unsubscribe();
  await post("/settings/push/off", {});
}

/** The server knows a browser by its sign-in, which does not last as long as a subscription. It is not asked for a new one:
 * signing out ends it, and so can another browser. */
async function renew() {
  if (refusal() || Notification.permission !== "granted") return;
  if (sessionStorage.getItem(RENEWED) === dataset.browser) return;
  const worker = await navigator.serviceWorker.getRegistration();
  const subscription = await worker?.pushManager.getSubscription();
  if (!subscription) return;
  await post("/settings/push/renew", { endpoint: subscription.endpoint });
  sessionStorage.setItem(RENEWED, dataset.browser);
}

document.addEventListener("click", async (event) => {
  const button = event.target.closest("button[data-push]");
  if (!button) return;
  button.disabled = true;
  try {
    await (button.dataset.push === "on" ? turnOn() : turnOff());
  } catch (error) {
    dispatchEvent(new CustomEvent("kit-flash", { detail: { message: error.message, bad: true } }));
  } finally {
    button.disabled = false;
  }
});

renew().catch((error) => console.warn("could not renew the subscription to notifications", error));
