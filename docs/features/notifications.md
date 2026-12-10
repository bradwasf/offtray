# "New email" notifications on your devices (Web Push)

Offtray can show a "New email" notification on a phone, tablet or computer
browser even when the app isn't open. It uses Web Push, the standard every
current browser supports. This page explains what it does, what the push
services can see and how to turn it on.

The Mac app has its own native notifications (Settings › Behaviour). This
page is about browsers and Home Screen web apps.

## What a notification says

Only that new email arrived. Optionally, the number of new messages ("Include
the number of new messages", off by default). Never the sender, the subject,
the account, an address or any text of a message.

The server sends one of exactly three messages, as JSON, encrypted for your
device:

```text
{"v":1,"kind":"new_mail"}
{"v":1,"kind":"new_mail","count":3}
{"v":1,"kind":"test"}
```

Your browser decrypts it and hands it to the page's service worker, which
shows a generic notification; tapping it opens Offtray.

## What the push services see

Notifications travel through the push service your browser uses:

| Browser                                     | Push service                                           |
| ------------------------------------------- | ------------------------------------------------------ |
| Safari (macOS, iPhone and iPad Home Screen) | Apple (`*.push.apple.com`)                             |
| Chrome, Edge (non-Windows), Brave, Opera    | Google Firebase Cloud Messaging (`fcm.googleapis.com`) |
| Firefox                                     | Mozilla (`updates.push.services.mozilla.com`)          |
| Edge on Windows                             | Microsoft (`*.notify.windows.com`)                     |

The push service **cannot read** a notification: each one is encrypted for
your device (RFC 8291) and padded so every notification is exactly 230 bytes.
It **does see**:

- **when** a notification is sent (so, roughly, when new mail arrived, at most
  once every three minutes per device);
- **its size**, which is always the same;
- **the subscription address** your browser was given, which identifies your
  browser to that push service;
- **your server's IP address**, because the server connects to it;
- the server's public push key and a contact address,
  `mailto:push@offtray.invalid`. That address is deliberately a placeholder
  on a reserved domain so it can't identify you. The cost: a push service
  that wants to report abuse has no one to write to. Offtray sends very few
  messages, so this is unlikely to matter.

The push service is a third party the server contacts **only after you turn
notifications on** for at least one device. Nothing is sent to it otherwise.

## Turning it on

Settings › Notifications › **Turn on**. Your browser asks for permission
first. The prompt appears only after you click: Offtray never asks on its
own.

- **iPhone and iPad (iOS/iPadOS 16.4 or later)**: Safari offers push only to
  web apps on the Home Screen. Open Offtray in Safari, tap Share › **Add to
  Home Screen**, open it from the Home Screen, sign in, then turn
  notifications on there. In a normal Safari tab the page explains this
  instead of offering the button.
- **Desktop browsers**: the page must be on a secure address (your HTTPS
  origin, or `http://127.0.0.1` on the server machine itself).
- **Send a test** sends a test notification to this device only.
- **Turn off** removes this device's subscription on the server and in the
  browser.

### Choices (they apply to every device)

- **Notify about new email**: master switch. Devices stay subscribed while it
  is off.
- **Include the number of new messages**: off by default.
- **Quiet hours**: no notifications between two hours in your timezone
  (Settings › Behaviour › Time zone). Mail that arrives during quiet hours is
  not announced later.
- **Accounts**: turn notifications off for single accounts.

### Devices

The list shows every device that turned notifications on, which push service
it uses and when the last notification was delivered. **Remove** stops
notifications to it (the device stays signed in).

A subscription belongs to the device's sign-in session. Signing that device
out, removing it under Devices & security, or letting its session end (30 days
after sign-in, or 7 days without use) removes its subscription too. Open
Offtray on the device at least once a week to keep notifications coming.

At most 20 devices can receive notifications.

## When notifications are sent

- Only for **new unread mail in an inbox** found by the regular background
  sync. Adding an account, its first download and older mail fetched later
  never notify.
- At most **one notification per device every three minutes**. Mail that
  arrives in between is counted into the next one.
- A notification waits at the push service for up to 12 hours if the device
  is offline; a newer one replaces an older one still waiting.
- Delivery is **best effort**. If the push service is busy or down, the server
  retries a few times (30 seconds, then 2 and 8 minutes, or as long as the
  service asks) and then gives up. When the push service says a subscription
  no longer exists, the server deletes it.

## Security and privacy design

- The server only contacts push services on a fixed allowlist
  (`ALLOWED_PUSH_HOSTS` in `crates/offtray-push/src/endpoint.rs`): HTTPS on
  port 443, no IP addresses, no user names in the address, and every address
  the name resolves to must be public. Redirects are never followed.
- Connections use the project's TLS policy (Rustls with AWS-LC, certificate
  verification always on, hybrid post-quantum key exchange where the push
  service supports it), with timeouts on name resolution (5 s), connecting
  (10 s) and the whole exchange (20 s).
- The server's push key (VAPID, ECDSA P-256) is created the first time
  notifications are turned on. Its private half is kept in the server's
  secret store (the Keychain, or the encrypted secret file); the database
  holds only the public half. If the private key is lost, every subscription
  is removed and devices turn notifications on again.
- Subscription addresses and keys are stored in the encrypted database, are
  never shown in the UI or API responses and never written to logs.
- Web Push encryption is ECDH P-256, HKDF-SHA-256 and AES-128-GCM, as the
  standard requires; it is not post-quantum. See
  [ADR 0022](../architecture/adr/0022-web-push.md) for why that is acceptable
  for a message that only says "new email".

## Verification status

The server, its routes and the Settings page are tested against a local fake
push service (decrypting what arrives) and a fake browser push API; see
[`crates/offtray-server/README.md`](../../crates/offtray-server/README.md)
and `apps/web/e2e/notifications.spec.ts`. **Delivery to a real iPhone, iPad
or desktop browser through a real push service has not been run** (status
`NOT RUN` in the [acceptance matrix](../acceptance-matrix.md)). The page's
service worker (its `push` and `notificationclick` handlers) is part of the
PWA work and is needed for notifications to appear.

### Owner checklist (real devices)

Run on a server reachable at your HTTPS origin, with the PWA's service worker
in the build:

1. Desktop Chrome or Edge: Settings › Notifications › Turn on → allow → the
   device appears with "Google Firebase Cloud Messaging". Send a test → a
   notification arrives within a few seconds.
2. Firefox: the same, "Mozilla Push".
3. Safari on macOS: the same, "Apple Push".
4. iPhone or iPad: in a Safari tab the page shows the Add to Home Screen
   explanation; from the Home Screen app the Turn on flow works and a test
   arrives with the screen locked.
5. Send yourself mail from another address; within one sync interval a "New
   email" notification arrives on each device; several messages within three
   minutes give one more notification, not one each.
6. Turn on "Include the number of new messages": the next notification shows
   the count.
7. Quiet hours covering now: no notification; after they end, the next mail
   notifies.
8. Sign the phone out from another device: it no longer receives
   notifications, and it disappears from the device list.
9. Clear the site's data in one browser (this drops its subscription at the
   push service), then send yourself mail: after the push service answers
   404 or 410, that device disappears from the list.
10. Check the server log at `--log debug`: no subscription address, key or
    mail detail appears.
