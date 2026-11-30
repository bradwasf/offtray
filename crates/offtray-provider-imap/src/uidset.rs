//! A set of UIDs held as sorted, non-adjacent closed ranges. UIDs in a folder
//! are mostly contiguous, so this stays small, and it serializes directly to
//! an IMAP sequence set (`1:5,7`).

use std::fmt;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UidSet {
    ranges: Vec<(u32, u32)>,
}

impl UidSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_iter_unsorted(values: impl IntoIterator<Item = u32>) -> Self {
        let mut v: Vec<u32> = values.into_iter().filter(|u| *u > 0).collect();
        v.sort_unstable();
        v.dedup();
        let mut set = Self::new();
        for u in v {
            set.insert(u);
        }
        set
    }

    /// Parses `1:3,5`; `None` for anything malformed.
    pub fn parse(text: &str) -> Option<Self> {
        let mut set = Self::new();
        if text.is_empty() {
            return Some(set);
        }
        for piece in text.split(',') {
            let (lo, hi) = if let Some((a, b)) = piece.split_once(':') {
                (num(a)?, num(b)?)
            } else {
                let v = num(piece)?;
                (v, v)
            };
            if lo == 0 || hi < lo {
                return None;
            }
            set.insert_range(lo, hi);
        }
        Some(set)
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    pub fn len_u64(&self) -> u64 {
        self.ranges
            .iter()
            .map(|(lo, hi)| u64::from(*hi) - u64::from(*lo) + 1)
            .sum()
    }

    /// Index of the first range whose start is greater than `uid`.
    fn upper(&self, uid: u32) -> usize {
        self.ranges.partition_point(|(lo, _)| *lo <= uid)
    }

    pub fn contains(&self, uid: u32) -> bool {
        let i = self.upper(uid);
        i > 0 && self.ranges.get(i - 1).is_some_and(|(_, hi)| *hi >= uid)
    }

    pub fn insert(&mut self, uid: u32) {
        self.insert_range(uid, uid);
    }

    fn insert_range(&mut self, lo: u32, hi: u32) {
        let mut start = lo;
        let mut end = hi;
        // First range that could touch [lo, hi].
        let mut first = self
            .ranges
            .partition_point(|(_, h)| h.saturating_add(1) < lo);
        let mut last = first;
        while let Some(&(l, h)) = self.ranges.get(last) {
            if l > hi.saturating_add(1) {
                break;
            }
            start = start.min(l);
            end = end.max(h);
            last += 1;
        }
        if first > self.ranges.len() {
            first = self.ranges.len();
        }
        self.ranges.splice(first..last, [(start, end)]);
    }

    pub fn remove(&mut self, uid: u32) {
        let i = self.upper(uid);
        if i == 0 {
            return;
        }
        let idx = i - 1;
        let Some(&(lo, hi)) = self.ranges.get(idx) else {
            return;
        };
        if hi < uid {
            return;
        }
        let mut replacement = Vec::with_capacity(2);
        if lo < uid {
            replacement.push((lo, uid - 1));
        }
        if uid < hi {
            replacement.push((uid + 1, hi));
        }
        self.ranges.splice(idx..=idx, replacement);
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = u32> + '_ {
        self.ranges.iter().flat_map(|(lo, hi)| *lo..=*hi)
    }

    #[cfg(test)]
    pub fn max(&self) -> Option<u32> {
        self.ranges.last().map(|(_, hi)| *hi)
    }
}

fn num(text: &str) -> Option<u32> {
    if text.is_empty() || text.len() > 10 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

impl fmt::Display for UidSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, (lo, hi)) in self.ranges.iter().enumerate() {
            if i > 0 {
                f.write_str(",")?;
            }
            if lo == hi {
                write!(f, "{lo}")?;
            } else {
                write!(f, "{lo}:{hi}")?;
            }
        }
        Ok(())
    }
}

/// Compacts UIDs into an IMAP sequence set.
pub fn sequence_set(values: impl IntoIterator<Item = u32>) -> String {
    UidSet::from_iter_unsorted(values).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_compact_ranges() {
        let mut set = UidSet::from_iter_unsorted([5, 1, 2, 3, 9, 10]);
        assert_eq!(set.to_string(), "1:3,5,9:10");
        set.insert(4);
        set.remove(10);
        assert_eq!(set.to_string(), "1:5,9");
        assert_eq!(
            UidSet::parse(&set.to_string()).map(|s| s.len_u64()),
            Some(6)
        );
        assert_eq!(set.iter().rev().collect::<Vec<_>>(), vec![9, 5, 4, 3, 2, 1]);
        assert!(set.contains(9) && !set.contains(6) && !set.contains(0));
        set.remove(3);
        assert_eq!(set.to_string(), "1:2,4:5,9");
        set.insert(3);
        set.insert(7);
        set.insert(8);
        set.insert(6);
        assert_eq!(set.to_string(), "1:9");
        set.insert(u32::MAX);
        assert_eq!(set.max(), Some(u32::MAX));
    }

    #[test]
    fn rejects_malformed() {
        for bad in ["1:a", "0", "3:1", ",", "1,,2", "-1", "99999999999"] {
            assert!(UidSet::parse(bad).is_none(), "{bad}");
        }
    }
}
