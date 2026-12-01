# Yahoo Mail

**Status:** `implemented` (IMAP/SMTP preset `yahoo`). Not tested against
Yahoo.

| Setting            | Value (from the preset)                                                                          |
| ------------------ | ------------------------------------------------------------------------------------------------ |
| IMAP               | `imap.mail.yahoo.com`, port 993, TLS                                                             |
| SMTP               | `smtp.mail.yahoo.com`, port 465, TLS                                                             |
| Sign-in            | an app password                                                                                  |
| Domains recognised | `yahoo.com`, `ymail.com`, `rocketmail.com`                                                       |
| Source             | [Yahoo Help: IMAP server settings](https://help.yahoo.com/kb/SLN4075.html), consulted 2026-11-30 |

Generate an app password in your Yahoo account's security settings and use it
in Offtray. Do not turn off two-step verification. Offtray appends a copy of
sent mail to Sent itself.
