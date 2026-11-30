//! Attachment downloads: default-name hygiene for the save panel.
//!
//! The suggested name is server- or mail-controlled. The save panel shows a
//! safe default: last path component only, no control, format or
//! bidirectional-override characters (extension spoofing), no `:` (a path
//! separator in Finder), no leading dots (hidden files), bounded length.
//! The file is never opened by the app and gets the quarantine attribute.

pub const FALLBACK: &str = "Attachment";
pub const MAX_LENGTH: usize = 200;

pub fn sanitize(suggested: Option<&str>) -> String {
    let Some(name) = suggested else {
        return FALLBACK.to_owned();
    };
    let normalized = name.replace('\\', "/");
    let last = normalized.rsplit('/').find(|s| !s.is_empty()).unwrap_or("");
    let cleaned: String = last
        .chars()
        .filter(|c| {
            *c == ' '
                || !(c.is_control()
                    || c.is_whitespace()
                    || *c == ':'
                    || crate::policy::external::is_format_char(*c))
        })
        .collect();
    let mut cleaned = cleaned.trim().trim_start_matches('.').trim().to_owned();
    if cleaned.chars().count() > MAX_LENGTH {
        let ext = cleaned
            .rsplit_once('.')
            .map(|(_, e)| e)
            .filter(|e| !e.is_empty() && e.chars().count() <= 16 && !e.contains(' '))
            .map_or_default(|e| format!(".{e}"));
        let keep = MAX_LENGTH - ext.chars().count();
        cleaned = cleaned.chars().take(keep).collect::<String>() + &ext;
    }
    if cleaned.is_empty() || cleaned.chars().all(|c| c == '.') {
        FALLBACK.to_owned()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_matrix() {
        let cases: [(Option<&str>, &str); 14] = [
            (None, "Attachment"),
            (Some(""), "Attachment"),
            (Some("report.pdf"), "report.pdf"),
            (Some("../../etc/passwd"), "passwd"),
            (Some("a\\b\\c.txt"), "c.txt"),
            (Some(".hidden"), "hidden"),
            (Some("..."), "Attachment"),
            (Some("in\u{202E}fdp.exe"), "infdp.exe"),
            (Some("x\u{0}y\n.txt"), "xy.txt"),
            (Some("a:b.txt"), "ab.txt"),
            (Some("  spaced name.txt  "), "spaced name.txt"),
            (Some("photo\u{2066}.jpg"), "photo.jpg"),
            (Some("dir/"), "dir"),
            (Some("zero\u{200B}width.pdf"), "zerowidth.pdf"),
        ];
        for (input, expected) in cases {
            assert_eq!(sanitize(input), expected, "{input:?}");
        }
        let long = format!("{}.pdf", "n".repeat(400));
        let s = sanitize(Some(&long));
        assert_eq!(s.chars().count(), MAX_LENGTH);
        assert_eq!(s.rsplit_once('.').map(|(_, e)| e), Some("pdf"));
    }
}
