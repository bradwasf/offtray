# Changelog

See the [development history](docs/development/pre-release-history.md) for changes before 1.0.

## [Unreleased]

## [1.0.0] - 2026-12-15

### Offtray for Mac

- Install the Mac app with Homebrew on Apple Silicon running macOS 14 or later. The app includes the sync engine and uses the macOS Keychain.
- Bring Gmail, Google Workspace, iCloud Mail, Outlook.com, Microsoft 365, Fastmail, Yahoo Mail, Zoho Mail, GMX, mail.com and other IMAP and SMTP accounts into one inbox.
- Search your encrypted local mail, organize conversations with folders and rules, and use the command palette to work from the keyboard.
- Schedule messages, undo sends and sync supported drafts with your provider.
- Keep remote images blocked until you choose to load them. The app runs inside the macOS App Sandbox.

### Installation and upgrades

- Homebrew builds the app from pinned source and signs it locally on your Mac. There is no prebuilt installer.
- Back up and quit the app before upgrading. Earlier builds that use a database schema older than version 10 cannot reopen an upgraded store.
