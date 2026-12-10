//! A tiny RFC 5322 builder for synthetic test messages (reserved domains
//! only). Mirrors `syntheticMessage` from `packages/testing-protocols`.

use std::fmt::Write as _;

/// Builder for one synthetic message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntheticMessage {
    pub from: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub subject: String,
    /// Epoch milliseconds of the `Date` header.
    pub date_ms: i64,
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub body: String,
    pub attachment_name: Option<String>,
    /// Extra header fields `(name, value)`, written before `MIME-Version`.
    pub extra_headers: Vec<(String, String)>,
}

impl Default for SyntheticMessage {
    fn default() -> Self {
        Self {
            from: "Sender Example <sender@example.test>".to_owned(),
            to: vec!["Recipient Example <user@example.test>".to_owned()],
            cc: Vec::new(),
            subject: "Synthetic message".to_owned(),
            // 2026-06-01T00:00:00Z
            date_ms: 1_780_272_000_000,
            message_id: None,
            in_reply_to: None,
            references: Vec::new(),
            body: "Synthetic body text.".to_owned(),
            attachment_name: None,
            extra_headers: Vec::new(),
        }
    }
}

impl SyntheticMessage {
    pub fn new(subject: &str) -> Self {
        Self {
            subject: subject.to_owned(),
            ..Self::default()
        }
    }
    #[must_use]
    pub fn from(mut self, from: &str) -> Self {
        from.clone_into(&mut self.from);
        self
    }
    #[must_use]
    pub fn to(mut self, to: &[&str]) -> Self {
        self.to = to.iter().map(|s| (*s).to_owned()).collect();
        self
    }
    #[must_use]
    pub fn date_ms(mut self, ms: i64) -> Self {
        self.date_ms = ms;
        self
    }
    #[must_use]
    pub fn message_id(mut self, id: &str) -> Self {
        self.message_id = Some(id.to_owned());
        self
    }
    #[must_use]
    pub fn in_reply_to(mut self, id: &str) -> Self {
        self.in_reply_to = Some(id.to_owned());
        self
    }
    #[must_use]
    pub fn references(mut self, ids: &[&str]) -> Self {
        self.references = ids.iter().map(|s| (*s).to_owned()).collect();
        self
    }
    #[must_use]
    pub fn body(mut self, body: &str) -> Self {
        body.clone_into(&mut self.body);
        self
    }
    #[must_use]
    pub fn attachment(mut self, name: &str) -> Self {
        self.attachment_name = Some(name.to_owned());
        self
    }

    /// Adds a header field (for example `List-Id`).
    #[must_use]
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.extra_headers.push((name.to_owned(), value.to_owned()));
        self
    }

    /// The message as CRLF-terminated bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = String::new();
        let _ = write!(out, "From: {}\r\n", self.from);
        if !self.to.is_empty() {
            let _ = write!(out, "To: {}\r\n", self.to.join(", "));
        }
        if !self.cc.is_empty() {
            let _ = write!(out, "Cc: {}\r\n", self.cc.join(", "));
        }
        let _ = write!(out, "Subject: {}\r\n", self.subject);
        let _ = write!(out, "Date: {}\r\n", rfc5322_date(self.date_ms));
        if let Some(id) = &self.message_id {
            let _ = write!(out, "Message-ID: {id}\r\n");
        }
        if let Some(id) = &self.in_reply_to {
            let _ = write!(out, "In-Reply-To: {id}\r\n");
        }
        if !self.references.is_empty() {
            let _ = write!(out, "References: {}\r\n", self.references.join(" "));
        }
        for (name, value) in &self.extra_headers {
            let _ = write!(out, "{name}: {value}\r\n");
        }
        out.push_str("MIME-Version: 1.0\r\n");
        match &self.attachment_name {
            None => {
                out.push_str("Content-Type: text/plain; charset=utf-8\r\n\r\n");
                out.push_str(&self.body.replace('\n', "\r\n"));
                out.push_str("\r\n");
            }
            Some(name) => {
                let boundary = "=_offtray_synthetic_boundary";
                let _ = write!(
                    out,
                    "Content-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\r\n--{boundary}\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{}\r\n--{boundary}\r\nContent-Type: text/plain; name=\"{name}\"\r\nContent-Disposition: attachment; filename=\"{name}\"\r\n\r\nattachment content\r\n--{boundary}--\r\n",
                    self.body
                );
            }
        }
        out.into_bytes()
    }
}

/// Formats epoch milliseconds as an RFC 5322 date in UTC.
pub fn rfc5322_date(ms: i64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let weekday = DAYS[usize::try_from(days.rem_euclid(7)).unwrap_or(0)];
    let month = MONTHS[usize::try_from(m - 1).unwrap_or(0)];
    format!(
        "{weekday}, {d:02} {month} {y} {:02}:{:02}:{:02} +0000",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Howard Hinnant's days-to-civil algorithm.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_dates() {
        assert_eq!(rfc5322_date(0), "Thu, 01 Jan 1970 00:00:00 +0000");
        assert_eq!(
            rfc5322_date(1_780_272_000_000),
            "Mon, 01 Jun 2026 00:00:00 +0000"
        );
    }
}
