//! Provider presets for generic IMAP/SMTP accounts.
//!
//! Every host, port and credential requirement below was checked against the
//! provider's own help page (`help_url`) on 2026-11-30 (see the README's
//! verification table). None is `live-tested`: the adapter is exercised only
//! against local fakes. Gmail and Microsoft accounts use their API adapters
//! and deliberately have no IMAP preset here. AOL is not listed: its official
//! help pages could not be read to re-verify the settings.

use offtray_contracts::capabilities::{
    AuthMethod, ProviderKind, ProviderPreset, ServerEndpoint, SupportStatus, TransportSecurity,
};
use serde::{Deserialize, Serialize};

pub const CUSTOM_PRESET_ID: &str = "custom";

/// A form of the account's email address used as a login name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UsernameForm {
    /// The whole address, `name@domain`.
    EmailAddress,
    /// The name part before the last `@`.
    LocalPart,
}

/// What a provider documents as its IMAP and SMTP login names, as forms of
/// the account's address. Presets without guidance use the address (or what
/// the owner types) for both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsernameGuidance {
    /// The IMAP login name to try first.
    pub imap: UsernameForm,
    /// The one form to try next if the server rejects `imap`.
    pub imap_fallback: Option<UsernameForm>,
    pub smtp: UsernameForm,
}

/// Login names derived from an address by [`UsernameGuidance::derive`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedUsernames {
    pub imap: String,
    pub imap_fallback: Option<String>,
    pub smtp: String,
}

impl UsernameForm {
    /// This form of `address`; `None` when it has no usable `@`.
    pub fn of(self, address: &str) -> Option<String> {
        let (local, domain) = address.trim().rsplit_once('@')?;
        if local.is_empty() || domain.is_empty() {
            return None;
        }
        Some(match self {
            Self::EmailAddress => format!("{local}@{domain}"),
            Self::LocalPart => local.to_owned(),
        })
    }
}

impl UsernameGuidance {
    pub fn derive(&self, address: &str) -> Option<DerivedUsernames> {
        Some(DerivedUsernames {
            imap: self.imap.of(address)?,
            imap_fallback: match self.imap_fallback {
                Some(form) => Some(form.of(address)?),
                None => None,
            },
            smtp: self.smtp.of(address)?,
        })
    }
}

/// User-name guidance of a preset, where its provider documents one that is
/// not simply "the full address for both".
///
/// iCloud Mail (<https://support.apple.com/en-us/102525>, read 2026-11-30):
/// the IMAP user name "is usually the name of your iCloud Mail email address
/// (for example, johnappleseed, not johnappleseed@icloud.com). If your email
/// client app can't connect to iCloud Mail using just the name of your email
/// address, try using the full address."; the SMTP user name is "Your full
/// iCloud Mail email address". Not verified against the live service.
pub fn username_guidance(preset_id: &str) -> Option<UsernameGuidance> {
    match preset_id {
        "icloud" => Some(UsernameGuidance {
            imap: UsernameForm::LocalPart,
            imap_fallback: Some(UsernameForm::EmailAddress),
            smtp: UsernameForm::EmailAddress,
        }),
        _ => None,
    }
}

#[allow(clippy::unnecessary_wraps)]
fn endpoint(host: &str, port: u16, security: TransportSecurity) -> Option<ServerEndpoint> {
    Some(ServerEndpoint {
        host: host.to_owned(),
        port,
        security,
    })
}

fn notes(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|s| (*s).to_owned()).collect()
}

fn domains(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

/// All presets, in display order.
#[allow(clippy::too_many_lines)]
pub fn presets() -> Vec<ProviderPreset> {
    use TransportSecurity::{Starttls, Tls};
    let public = |id: &str,
                  name: &str,
                  domain_list: &[&str],
                  imap: Option<ServerEndpoint>,
                  smtp: Option<ServerEndpoint>,
                  auth_methods: Vec<AuthMethod>,
                  help_url: &str,
                  note_lines: &[&str]| ProviderPreset {
        id: id.to_owned(),
        name: name.to_owned(),
        provider: ProviderKind::ImapSmtp,
        status: SupportStatus::Implemented,
        domains: domains(domain_list),
        imap,
        smtp,
        auth_methods,
        help_url: Some(help_url.to_owned()),
        notes: notes(note_lines),
        // No consulted page states that SMTP submissions are saved to Sent
        // automatically. A duplicate is recoverable; a missing copy is not.
        automatic_sent_copy: false,
    };
    vec![
        public(
            "icloud",
            "iCloud Mail",
            &["icloud.com", "me.com", "mac.com"],
            endpoint("imap.mail.me.com", 993, Tls),
            endpoint("smtp.mail.me.com", 587, Starttls),
            vec![AuthMethod::AppPassword],
            "https://support.apple.com/en-us/102525",
            &[
                "Requires an app-specific password created in your Apple Account settings; your Apple Account password will not work.",
                "Apple documents the IMAP user name as the part of your iCloud Mail address before the @, or the full address if that does not work, and the SMTP user name as the full address. Offtray tries the name part first and the full address once if the name part is rejected, and uses the full address for sending. Not yet tested against a live iCloud account.",
            ],
        ),
        public(
            "fastmail",
            "Fastmail",
            &["fastmail.com", "fastmail.fm"],
            endpoint("imap.fastmail.com", 993, Tls),
            endpoint("smtp.fastmail.com", 465, Tls),
            vec![AuthMethod::AppPassword],
            "https://www.fastmail.help/hc/en-us/articles/1500000278342-Server-names-and-ports",
            &[
                "Requires an app password; your regular Fastmail password will not work.",
                "IMAP and SMTP are not included in Basic plans.",
                "Use your full Fastmail address as the user name.",
            ],
        ),
        public(
            "yahoo",
            "Yahoo Mail",
            &["yahoo.com", "ymail.com", "rocketmail.com"],
            endpoint("imap.mail.yahoo.com", 993, Tls),
            endpoint("smtp.mail.yahoo.com", 465, Tls),
            vec![AuthMethod::AppPassword],
            "https://help.yahoo.com/kb/SLN4075.html",
            &["Generate an app password in your Yahoo account security settings and use it here."],
        ),
        public(
            "zoho",
            "Zoho Mail (personal and free organization accounts)",
            &["zoho.com", "zohomail.com"],
            endpoint("imap.zoho.com", 993, Tls),
            endpoint("smtp.zoho.com", 465, Tls),
            vec![AuthMethod::AppPassword, AuthMethod::Password],
            "https://www.zoho.com/mail/help/imap-access.html",
            &[
                "Turn on IMAP Access in Zoho Mail settings (Mail Accounts) first.",
                "Newly created free-plan accounts do not include IMAP access.",
                "With two-factor authentication or SAML sign-in, use an application-specific password.",
                "These hosts are for the zoho.com data center. Accounts in other regions use the servers shown under \"Server Configuration Details\" in Zoho Mail settings; use the Custom entry for those.",
            ],
        ),
        public(
            "zoho-pro",
            "Zoho Mail (paid organization accounts)",
            &[],
            endpoint("imappro.zoho.com", 993, Tls),
            endpoint("smtppro.zoho.com", 465, Tls),
            vec![AuthMethod::AppPassword, AuthMethod::Password],
            "https://www.zoho.com/mail/help/imap-access.html",
            &[
                "For paid organization accounts on your own domain; use your full address as the user name.",
                "Your administrator may restrict IMAP access.",
                "With two-factor authentication or SAML sign-in, use an application-specific password.",
                "These hosts are for the zoho.com data center; accounts in other regions use the servers shown in Zoho Mail settings (Custom entry).",
            ],
        ),
        public(
            "gmx",
            "GMX (gmx.com)",
            &["gmx.com"],
            endpoint("imap.gmx.com", 993, Tls),
            endpoint("mail.gmx.com", 465, Tls),
            vec![AuthMethod::Password],
            "https://support.gmx.com/pop-imap/imap/server.html",
            &[
                "POP3/IMAP access is switched off by default; turn it on in your GMX mail settings first.",
                "Requires TLS 1.2 or newer.",
            ],
        ),
        public(
            "mail-com",
            "mail.com",
            &["mail.com"],
            endpoint("imap.mail.com", 993, Tls),
            endpoint("smtp.mail.com", 465, Tls),
            vec![AuthMethod::Password],
            "https://support.mail.com/pop-imap/imap/server.html",
            &[
                "POP3/IMAP access is switched off by default; activate POP3/IMAP in your mail.com settings first.",
            ],
        ),
        ProviderPreset {
            id: CUSTOM_PRESET_ID.to_owned(),
            name: "Custom IMAP/SMTP".to_owned(),
            provider: ProviderKind::ImapSmtp,
            status: SupportStatus::FixtureTested,
            domains: Vec::new(),
            imap: None,
            smtp: None,
            auth_methods: vec![AuthMethod::Password, AuthMethod::AppPassword],
            help_url: None,
            notes: notes(&[
                "Implicit TLS (IMAP 993, SMTP 465) or mandatory STARTTLS (IMAP 143, SMTP 587) only; plaintext is never used.",
                "Certificates are always verified. A private server may supply its own CA certificate.",
                "Servers on a private or local network, and non-standard ports, need your explicit approval.",
            ]),
            automatic_sent_copy: false,
        },
    ]
}

pub fn preset_by_id(id: &str) -> Option<ProviderPreset> {
    presets().into_iter().find(|p| p.id == id)
}

/// Public provider presets never get the private-network exception or extra CAs.
pub fn is_public_preset(id: Option<&str>) -> bool {
    id.is_some_and(|id| id != CUSTOM_PRESET_ID && preset_by_id(id).is_some())
}
