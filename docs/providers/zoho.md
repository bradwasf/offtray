# Zoho Mail

**Status:** `implemented` (IMAP/SMTP presets `zoho` and `zoho-pro`). Not
tested against Zoho.

| Preset     | For                                                                  | IMAP                         | SMTP                         |
| ---------- | -------------------------------------------------------------------- | ---------------------------- | ---------------------------- |
| `zoho`     | personal and free organization accounts (`zoho.com`, `zohomail.com`) | `imap.zoho.com`, 993, TLS    | `smtp.zoho.com`, 465, TLS    |
| `zoho-pro` | paid organization accounts on your own domain                        | `imappro.zoho.com`, 993, TLS | `smtppro.zoho.com`, 465, TLS |

Source: [Zoho Mail: IMAP access](https://www.zoho.com/mail/help/imap-access.html),
consulted 2026-11-30.

Notes from the presets:

- Turn on **IMAP Access** in Zoho Mail settings (Mail Accounts) first.
- Newly created free-plan accounts do not include IMAP access.
- With two-factor authentication or SAML sign-in, use an application-specific
  password. Sign-in: app password or password.
- For `zoho-pro`, use your full address as the user name; your administrator
  may restrict IMAP access.
- **Data center:** both presets use the `zoho.com` data center hosts. Accounts
  in other regions use the servers shown under "Server Configuration Details"
  in Zoho Mail settings; enter those with the
  [Custom IMAP/SMTP](custom-imap-smtp.md) option.
