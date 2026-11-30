//! Every address, hostname and URL in test data must use a domain reserved
//! for documentation and testing (RFC 2606, RFC 6761). A port of
//! `packages/testing/src/reserved.ts`, without regular expressions.

/// Exact second-level domains reserved by RFC 2606.
pub const RESERVED_DOMAINS: [&str; 3] = ["example.com", "example.org", "example.net"];
/// Top-level domains reserved by RFC 2606 / RFC 6761.
pub const RESERVED_TLDS: [&str; 4] = ["example", "test", "invalid", "localhost"];
/// XML namespace name SVG fixtures need; never dereferenced.
pub const ALLOWED_NAMESPACE_HOSTS: [&str; 1] = ["www.w3.org"];

/// True when `domain` is, or is below, a reserved domain or TLD.
pub fn is_reserved_domain(domain: &str) -> bool {
    let d = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    if d.is_empty() {
        return false;
    }
    if RESERVED_DOMAINS
        .iter()
        .any(|r| d == *r || d.ends_with(&format!(".{r}")))
    {
        return true;
    }
    let tld = d.rsplit('.').next().unwrap_or("");
    RESERVED_TLDS.contains(&tld)
}

fn is_host_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '.'
}

/// Reads a dotted host starting at `start`; returns it if it looks like one.
fn host_at(text: &str, start: usize) -> Option<String> {
    let rest = text.get(start..)?;
    let end = rest.find(|c: char| !is_host_char(c)).unwrap_or(rest.len());
    let host = rest[..end]
        .trim_end_matches(['.', '-'])
        .to_ascii_lowercase();
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 || labels.iter().any(|l| l.is_empty()) {
        return None;
    }
    let tld = labels.last().copied().unwrap_or("");
    // A TLD is alphabetic; tokens like `file.v2` or IP addresses are not hosts.
    if tld.len() < 2 || !tld.bytes().all(|b| b.is_ascii_lowercase()) {
        return None;
    }
    Some(host)
}

/// Every domain-like token in `text` (address domains and URL hosts) that
/// is not reserved, sorted and deduplicated.
pub fn find_unreserved_domains(text: &str) -> Vec<String> {
    let mut found = std::collections::BTreeSet::new();
    let mut consider = |host: Option<String>| {
        if let Some(h) = host
            && !is_reserved_domain(&h)
            && !ALLOWED_NAMESPACE_HOSTS.contains(&h.as_str())
        {
            found.insert(h);
        }
    };
    // Address domains: `local@host`.
    for (i, _) in text.match_indices('@') {
        let local_ok = text[..i]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric() || "._%+-".contains(c));
        if local_ok {
            consider(host_at(text, i + 1));
        }
    }
    // URL hosts: `scheme://[userinfo@]host` and protocol-relative `//host`.
    for (i, _) in text.match_indices("//") {
        let after = i + 2;
        let rest = text.get(after..).unwrap_or("");
        let authority_end = rest
            .find(|c: char| c == '/' || c.is_whitespace() || "\"'<>".contains(c))
            .unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        let host_start = authority.rfind('@').map_or(after, |p| after + p + 1);
        consider(host_at(text, host_start));
    }
    found.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_rules() {
        assert!(is_reserved_domain("example.com"));
        assert!(is_reserved_domain("mail.example.org"));
        assert!(is_reserved_domain("quillmere.example"));
        assert!(is_reserved_domain("sentinel.invalid"));
        assert!(!is_reserved_domain("example.co"));
        assert!(!is_reserved_domain("notexample.com"));
        assert_eq!(
            find_unreserved_domains(
                "a@b.example x@real-host.co https://u:p@evil.co/x //cdn.real.io/a file.v2 1.2.3.4 http://www.w3.org/2000/svg"
            ),
            vec!["cdn.real.io", "evil.co", "real-host.co"]
        );
    }
}
