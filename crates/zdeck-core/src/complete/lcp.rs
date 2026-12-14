//! Grapheme-safe longest common prefix.

use unicode_segmentation::UnicodeSegmentation;

/// Byte length of the longest common grapheme prefix of `a` and `b`.
fn common_prefix_len(a: &str, b: &str) -> usize {
    if a.is_ascii() && b.is_ascii() {
        let ab = a.as_bytes();
        let bb = b.as_bytes();
        let mut len = ab.iter().zip(bb.iter()).take_while(|(x, y)| x == y).count();
        // In UAX #29, CRLF ("\r\n") is the only multi-byte ASCII grapheme
        // cluster; never split between '\r' and '\n'.
        if len > 0
            && ab.get(len.saturating_sub(1)) == Some(&b'\r')
            && (ab.get(len) == Some(&b'\n') || bb.get(len) == Some(&b'\n'))
        {
            len = len.saturating_sub(1);
        }
        return len;
    }
    a.graphemes(true)
        .zip(b.graphemes(true))
        .take_while(|(x, y)| x == y)
        .fold(0_usize, |len, (grapheme, _)| {
            len.saturating_add(grapheme.len())
        })
}

/// Computes the longest common prefix of `values` without splitting grapheme clusters.
pub fn longest_common_prefix<'a>(values: impl IntoIterator<Item = &'a str>) -> String {
    let mut values = values.into_iter();
    let Some(first) = values.next() else {
        return String::new();
    };
    let mut prefix = first;
    for value in values {
        let len = common_prefix_len(prefix, value);
        prefix = prefix.get(..len).unwrap_or_default();
        if prefix.is_empty() {
            break;
        }
    }
    prefix.to_owned()
}

#[cfg(test)]
mod tests {
    use super::longest_common_prefix;

    #[test]
    fn handles_empty_single_and_disjoint() {
        assert_eq!(longest_common_prefix([]), "");
        assert_eq!(longest_common_prefix(["checkout"]), "checkout");
        assert_eq!(longest_common_prefix(["abc", "xyz"]), "");
    }

    #[test]
    fn shares_ascii_prefix() {
        assert_eq!(
            longest_common_prefix(["checkout", "cherry-pick", "chmod"]),
            "ch"
        );
        assert_eq!(longest_common_prefix(["src", "src/"]), "src");
    }

    #[test]
    fn never_splits_codepoints_or_graphemes() {
        // `ä` (2 bytes) vs `ö` (2 bytes) share the leading byte 0xC3.
        assert_eq!(longest_common_prefix(["äpfel", "öl"]), "");
        assert_eq!(longest_common_prefix(["größe", "größer"]), "größe");
        // Precomposed vs base + combining mark: the base `e` alone is not shared.
        assert_eq!(longest_common_prefix(["cafe\u{301}s", "cafe"]), "caf");
        assert_eq!(longest_common_prefix(["日本語", "日本"]), "日本");
        assert_eq!(longest_common_prefix(["👍🏽ok", "👍🏻ok"]), "");
    }
}
