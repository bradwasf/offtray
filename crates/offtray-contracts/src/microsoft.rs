//! Microsoft (Microsoft Graph) account schemas (`microsoft.ts`).

use serde::{Deserialize, Serialize};

use crate::ids::validated_string;
use crate::validate::{Validate, Validator};

validated_string!(
    /// The Microsoft Entra tenant a sign-in uses: `common`, `consumers`,
    /// `organizations`, a tenant ID or a tenant domain (at most 253
    /// characters).
    MicrosoftTenant,
    is_microsoft_tenant,
    "expected common, consumers, organizations, a tenant ID or a tenant domain"
);

/// True for a Microsoft Entra tenant the sign-in may use: `common`,
/// `consumers`, `organizations`, a tenant ID (GUID) or a tenant domain
/// (DNS name). Mirrors the `MicrosoftTenant` pattern in `microsoft.ts`.
pub fn is_microsoft_tenant(value: &str) -> bool {
    if value.is_empty() || value.len() > 253 {
        return false;
    }
    if matches!(value, "common" | "consumers" | "organizations") {
        return true;
    }
    is_guid(value) || is_domain(value)
}

fn is_guid(value: &str) -> bool {
    let groups: Vec<&str> = value.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8usize, 4, 4, 4, 12])
            .all(|(g, n)| g.len() == n && g.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn is_domain(value: &str) -> bool {
    let labels: Vec<&str> = value.split('.').collect();
    let Some((tld, rest)) = labels.split_last() else {
        return false;
    };
    !rest.is_empty()
        && (2..=63).contains(&tld.len())
        && tld.bytes().all(|b| b.is_ascii_alphabetic())
        && rest.iter().all(|l| {
            let b = l.as_bytes();
            (1..=63).contains(&b.len())
                && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
                && b.first().is_some_and(u8::is_ascii_alphanumeric)
                && b.last().is_some_and(u8::is_ascii_alphanumeric)
        })
}

/// Create a Microsoft (Outlook.com, Microsoft 365) account from a completed
/// authorization. The `provider` tag is `microsoft-graph`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MicrosoftAccountRequest {
    /// Reference to a completed OAuth authorization held by the server
    /// (1-128 characters).
    pub authorization_id: String,
    /// 1-128 characters.
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub display_name: Option<String>,
}

impl Validate for MicrosoftAccountRequest {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("authorizationId", &self.authorization_id, 1, 128);
        v.opt_str_len("displayName", self.display_name.as_deref(), 1, 128);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tenants() {
        for ok in [
            "common",
            "consumers",
            "organizations",
            "00000000-0000-4000-8000-0000000000aa",
            "contoso.example.com",
            "tenant-1.onmicrosoft.example",
        ] {
            assert!(is_microsoft_tenant(ok), "{ok}");
        }
        for bad in [
            "",
            "Common ",
            "common/../x",
            "contoso",
            "-x.example.com",
            "x.example.c0m",
            "00000000-0000-4000-8000-0000000000a",
            "a b.example.com",
            "x.example.com/",
        ] {
            assert!(!is_microsoft_tenant(bad), "{bad}");
        }
    }
}
