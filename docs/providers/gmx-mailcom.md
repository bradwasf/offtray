# GMX (gmx.com) and mail.com

**Status:** `implemented` (IMAP/SMTP presets `gmx` and `mail-com`). Not
tested against either service.

| Preset                  | IMAP                      | SMTP                      | Sign-in  | Source (consulted 2026-11-30)                                               |
| ----------------------- | ------------------------- | ------------------------- | -------- | --------------------------------------------------------------------------- |
| `gmx` (`gmx.com`)       | `imap.gmx.com`, 993, TLS  | `mail.gmx.com`, 465, TLS  | password | [GMX: IMAP server](https://support.gmx.com/pop-imap/imap/server.html)       |
| `mail-com` (`mail.com`) | `imap.mail.com`, 993, TLS | `smtp.mail.com`, 465, TLS | password | [mail.com: IMAP server](https://support.mail.com/pop-imap/imap/server.html) |

Notes from the presets:

- POP3/IMAP access is switched off by default. Turn it on in your GMX or
  mail.com mail settings first.
- GMX requires TLS 1.2 or newer (Offtray never uses less).
- The `gmx` preset covers `gmx.com` only. `gmx.net` and `gmx.de` were not
  verified; use [Custom IMAP/SMTP](custom-imap-smtp.md) with the settings from
  their help pages.
- These services use your account password; Offtray stores it only in the
  secret store. If the service offers app passwords for your account, prefer
  one.
