# The installable web app (iPhone, iPad, Mac)

The web UI that every Offtray server serves can be installed: added to the
Home Screen of an iPhone or iPad, or to the Dock of a Mac. It then opens in
its own window, without the browser's address bar, and is still the same web
app from your own server. Nothing is downloaded from an app store or from
anywhere other than your server.

> [!IMPORTANT]
> The installable web app is implemented and tested in desktop Chromium and
> WebKit with emulated phone, foldable and tablet widths and touch input.
> It has **not yet been checked on a real iPhone or iPad**. The checks still
> to do are listed [below](#checks-on-real-devices-not-run-yet).

## What you need

- **An HTTPS address for your server.** Browsers install web apps (and run
  their service workers) only from HTTPS, or from the server's own loopback
  address on the machine it runs on. The simplest way is Tailscale Serve; see
  [remote access](../self-hosting/remote-access.md). A plain `http://` LAN
  address will not install.
- Safari on iOS or iPadOS 16.4 or later (for notifications), Safari 17 or
  later on macOS, or Chrome / Edge on a Mac.

## Install

**iPhone and iPad (Safari)**

1. Open the server's HTTPS address in Safari.
2. Tap **Share** (the square with an arrow), then **Add to Home Screen**.
   Scroll the list if you don't see it.
3. Leave **Open as Web App** on, and tap **Add**.
4. Open Offtray from the Home Screen and sign in once there, with a passkey
   or a pairing code. The Home Screen app keeps its own storage and sign-in,
   separate from Safari.

**Mac, Safari:** open the HTTPS address, choose **File › Add to Dock** (or
Share › Add to Dock), then **Add**. Open it from the Dock and sign in once.

**Mac, Chrome or Edge:** open the HTTPS address and click the install icon
at the right of the address bar, or choose **⋮ › Cast, save and share ›
Install page as app**.

The same steps are in the app under **Settings › Install on your devices**,
which also says whether the page you are on can be installed and whether you
are already using the installed app. That section is not shown in the
desktop app, which has its own window.

## What it does

- **Layouts by width, not by device.** Below 600 px wide (a phone, or a
  narrow window) the app is a single pane: the conversation opens full
  screen, with Back at the top and Done, Snooze, read / unread, Star, Trash
  and Reply in a toolbar at the bottom, within thumb reach. From 600 to
  980 px (an unfolded foldable, an iPad in portrait or in Split View) the
  list and the conversation sit side by side and the mailboxes open as a
  drawer. Wider than that, three panes. Rotating, unfolding or resizing keeps
  the open conversation, the selection, the list position and a message you
  are writing.
- **Touch.** Swipe a conversation left for Done (Snooze where an account has
  no archive) or right to mark it read or unread; a short swipe holds the
  buttons open. Every swipe action is also a key (E, H, U), a menu item and
  a toolbar button. Touch targets are at least 44 px, nothing depends on
  hover, and pinch zoom is never disabled.
- **Keyboards and trackpads on an iPad** work as on a Mac: shortcuts, focus
  rings, hover actions on list rows.
- **The screen edges.** Content stays clear of the notch, the rounded
  corners and the home indicator, and a message being written stays above
  the on-screen keyboard.
- **Opening without a connection.** A service worker keeps the app's own
  files (the page, scripts, styles and the manifest), so the app opens when
  the server can't be reached and says so: offline, can't reach the server,
  or reconnecting. Mail is not shown offline.
- **Updates.** When the server is updated, the app offers **Reload**; it
  never reloads by itself while you are reading or writing.
- **Notifications.** Where notifications are turned on in Settings, the
  service worker shows "New email" or "3 new emails",
  titled Offtray. A notification never contains a sender, subject or any
  other part of a message. Tapping it opens or focuses the app.

## Limits

- **No mail offline.** Mail, attachments and anything else the server sends
  after sign-in are never stored by the service worker; API requests always
  go to the network. When the server can't be reached the app opens to a
  page that says so, and mail appears again when the connection is back.
- **A message being written is kept in memory only.** If the connection
  drops while you write, the composer says the message isn't saved yet. Keep
  the window open: it saves as soon as the connection is back. Closing the
  app or reloading before then loses the unsaved changes.
- **iPhone and iPad need the Home Screen app for notifications.** Safari
  tabs on iOS and iPadOS cannot receive web push; the installed app can,
  after you allow notifications from inside it.
- **Storage can be cleared.** The system may remove the app's stored files
  when the device is low on space, and Safari may remove the storage of a
  site you have not used for a while. The app then loads its files from the
  server again; the sign-in may need to be repeated.
- **Signing out** (or the server ending the session) deletes every cache
  except the app's own files.
- **HTML mail wider than the screen** scrolls sideways inside its frame
  rather than being reflowed.

## How it works

- `/manifest.webmanifest` is generated at build time from
  `project.config.json` (name) and the design tokens (colours). The icons it
  names are under `/icons/`.
- `/sw.js` is built from `apps/web/src/sw/` without any third-party library.
  It precaches only the page and the build's hashed assets, answers
  navigations network first (the cached page after six seconds or when the
  network fails), and never handles `/api/` requests. A new worker waits
  until you choose **Reload**.
- The server sends `/sw.js` with `Cache-Control: no-store` and its own
  restrictive Content-Security-Policy; the page's policy adds only
  `worker-src 'self'` and `manifest-src 'self'`. See
  [`crates/offtray-server/README.md`](../../crates/offtray-server/README.md).

Developer notes are in [`apps/web/README.md`](../../apps/web/README.md).

## Checks on real devices (not run yet)

Everything above was verified in Playwright (desktop Chromium and WebKit,
emulated sizes and touch). These checks need a person with the devices and
the server reachable over HTTPS (for example with Tailscale Serve). Each is
recorded as `NOT RUN` in the
[acceptance matrix](../acceptance-matrix.md) until done.

**iPhone (Safari, iOS 16.4 or later)**

1. Open the HTTPS address in Safari. Settings › Install on your devices says
   the address can be installed.
2. Add to Home Screen. The icon and the name "Offtray" look right on the
   Home Screen, and the app opens without Safari's address bar, on a dark
   launch background.
3. Sign in with a passkey or a pairing code inside the installed app.
   Settings › Install on your devices now says you are using the installed
   app.
4. Portrait: the top bar clears the notch or Dynamic Island, the list and
   the compose button clear the home indicator, and nothing scrolls
   sideways. Rotate to landscape: content clears the notch on the side.
5. Open a conversation: it fills the screen, the bottom toolbar sits above
   the home indicator, and Back returns to the same scroll position.
6. Swipe a conversation left (Done) and right (read / unread); swipe a little
   and tap Snooze. Scrolling the list vertically never triggers a swipe, and
   a drag that starts at the very left edge of the screen is left to the
   system.
7. Compose: tap New message, type in the body with the on-screen keyboard
   open. The Send button stays visible above the keyboard. Rotate while
   writing: the text stays.
8. Turn on Airplane Mode and reopen the app from the app switcher (or force
   quit and reopen): it opens and says the device is offline, showing no
   mail. Turn Airplane Mode off: the inbox returns by itself.
9. While writing a message, turn on Airplane Mode: the composer says the
   message isn't saved yet. Turn it off: the warning goes, and the draft is
   on the server (check from another device).
10. Allow notifications in Settings inside the installed app and send a test notification: it shows "Test notification" titled
    Offtray, with no message content. New mail shows "New email". Tapping it
    opens the app.
11. Update the server to a new version while the app is open: the app offers
    Reload and does not reload by itself. Reload shows the new version.
12. Sign out: the app returns to sign-in.

**iPad (Safari, iPadOS 16.4 or later)**

1. Install as on the iPhone (steps 1 to 3).
2. Landscape full screen: three panes. Portrait: list and conversation, with
   the mailboxes in a drawer. Split View at one third: a single pane. Slide
   Over: a single pane. Changing between them keeps the open conversation
   and a message being written.
3. With a hardware keyboard: J / K, E, Escape and Cmd-K work, and focus
   rings show. With a trackpad: hovering a list row shows its actions.
4. Steps 6 to 12 of the iPhone list.

**Mac**

1. Safari: File › Add to Dock. Chrome: Install page as app. The app opens in
   its own window with the right icon and name.
2. Stop the server: the window says it can't reach the server and recovers
   when the server is back.
