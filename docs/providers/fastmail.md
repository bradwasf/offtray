# Fastmail

**Status:** `implemented` (IMAP/SMTP preset `fastmail`). Not tested against
Fastmail.

| Setting            | Value (from the preset)                                                                                                                    |
| ------------------ | ------------------------------------------------------------------------------------------------------------------------------------------ |
| IMAP               | `imap.fastmail.com`, port 993, TLS                                                                                                         |
| SMTP               | `smtp.fastmail.com`, port 465, TLS                                                                                                         |
| Sign-in            | an app password (your regular Fastmail password will not work)                                                                             |
| User name          | your full Fastmail address                                                                                                                 |
| Domains recognised | `fastmail.com`, `fastmail.fm`                                                                                                              |
| Source             | [Fastmail: Server names and ports](https://www.fastmail.help/hc/en-us/articles/1500000278342-Server-names-and-ports), consulted 2026-11-30 |

Notes from the preset:

- Create an app password in Fastmail's settings and use it in Offtray.
- IMAP and SMTP are not included in Fastmail's Basic plans.
- Offtray appends a copy of sent mail to Sent itself (the preset does not
  assume the server does).
