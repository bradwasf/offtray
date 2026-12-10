# Not supported, and why

## POP3

Offtray is a synchronized client: actions such as Done, trash, flags and
labels are applied at the provider and show up on every other client. POP3
has no folders, no flags beyond deletion, no archive and no change
notifications, and its usual mode (download, then delete from the server)
contradicts "mail stays with the provider". A POP3 adapter could not report
the capabilities the engine relies on. See
[ADR 0018](../architecture/adr/0018-no-pop3.md).

## An AOL preset

AOL is not in the preset list. Its official help pages render client-side and
returned no readable content when the presets were verified on 2026-11-30; the
only readable sources were third-party guides, and one official page title
pointed at a different host. Without an official, readable source the preset
stays out. If you know the correct settings from AOL's own documentation, you
can enter them with [Custom IMAP/SMTP](custom-imap-smtp.md), or propose a
preset with the source ([adding a provider](adding-a-provider.md)).

## Proton Mail and other encrypted-only ecosystems

Services that store mail end-to-end encrypted and do not offer standard IMAP
and SMTP to third-party clients cannot be reached by Offtray's adapters.
Proton offers IMAP/SMTP only through its own Bridge application, which runs on
your machine; whether Offtray works through such a bridge has not been tested,
and bridges typically present a locally generated certificate that you would
have to trust explicitly (Offtray never skips certificate verification). This
is not a supported configuration.

## Microsoft accounts through IMAP

Outlook.com and Microsoft 365 are supported through the Microsoft Graph
adapter ([microsoft.md](microsoft.md)). Offtray ships no Microsoft IMAP preset
by design.

## On-premises Exchange

Exchange Web Services and on-premises Exchange are not supported and not
planned. If your Exchange server offers standard IMAP and SMTP submission with
TLS, the Custom option may work; that is untested.

## Gmail through IMAP

There is no Gmail IMAP preset: Gmail is meant to use the Gmail API adapter
(fixture-tested, never tested against Google; see [Gmail](gmail.md)). The IMAP adapter does not implement OAuth2 (XOAUTH2).
Using Gmail through the Custom IMAP option is untested and not a supported
configuration.
