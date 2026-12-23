//! Explicit `@name` mentions in a chat message.
//!
//! Pure text logic: no database access. The caller supplies the names that may
//! be addressed (normally the room's members) and decides what a mention means.

/// Members addressed by an explicit `@name` in `text`.
///
/// Returns each mentioned member once, spelled as it appears in `members`, in
/// order of first appearance in `text`.
///
/// * Names match case-insensitively (ASCII only).
/// * A name may contain ASCII letters, digits, `.`, `-` and `_`. Trailing
///   `.`, `-` and `_` that are not part of a member name are treated as
///   punctuation, so `@claude.` and `@claude_` address `claude`, while
///   `@a.b.` addresses `a.b` when that is a member.
/// * The whole name must match: `@claude-code` does not address `claude`.
/// * Names that are not in `members` are ignored.
/// * An `@` that follows a letter, digit, `_`, `-` or `+` is treated as part
///   of an email address and ignored, as is `@name@host`.
///
/// The sender is not removed; a caller that must not address the author has to
/// filter it out.
pub fn targets(text: &str, members: &[String]) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut found: Vec<String> = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'@' {
            at += 1;
            continue;
        }
        // '@' and every name byte are ASCII, so these are char boundaries.
        let start = at + 1;
        let mut end = start;
        while end < bytes.len() && is_name_byte(bytes[end]) {
            end += 1;
        }
        let before = text[..at].chars().next_back();
        let after = text[end..].chars().next();
        at = end;
        if before.is_some_and(is_address_char) {
            continue;
        }
        if after.is_some_and(|c| c == '@' || c.is_alphanumeric()) {
            continue;
        }
        let mut candidate = &text[start..end];
        while !candidate.is_empty() {
            if let Some(member) = members
                .iter()
                .find(|member| member.eq_ignore_ascii_case(candidate))
            {
                if !found.iter().any(|seen| seen.eq_ignore_ascii_case(member)) {
                    found.push(member.clone());
                }
                break;
            }
            match candidate.as_bytes()[candidate.len() - 1] {
                b'.' | b'-' | b'_' => candidate = &candidate[..candidate.len() - 1],
                _ => break,
            }
        }
    }
    found
}

fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_')
}

/// Characters that, directly before `@`, make it read as an address.
fn is_address_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '+')
}

#[cfg(test)]
mod tests {
    use super::targets;

    fn members(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    fn room() -> Vec<String> {
        members(&["claude", "codex", "Dana.K", "build-bot", "qa_lead", "a.b"])
    }

    #[test]
    fn finds_a_plain_mention() {
        assert_eq!(targets("@claude please review", &room()), ["claude"]);
        assert_eq!(targets("please review, @codex", &room()), ["codex"]);
        assert_eq!(targets("@claude", &room()), ["claude"]);
    }

    #[test]
    fn matches_ascii_case_insensitively_and_returns_member_spelling() {
        assert_eq!(
            targets("@CLAUDE and @dana.k", &room()),
            ["claude", "Dana.K"]
        );
    }

    #[test]
    fn dedupes_in_order_of_first_appearance() {
        assert_eq!(
            targets(
                "@codex then @claude, then @Codex and @CLAUDE again",
                &room()
            ),
            ["codex", "claude"]
        );
    }

    #[test]
    fn supports_dots_dashes_and_underscores_in_names() {
        assert_eq!(
            targets("@Dana.K @build-bot @qa_lead @a.b", &room()),
            ["Dana.K", "build-bot", "qa_lead", "a.b"]
        );
    }

    #[test]
    fn ignores_trailing_punctuation() {
        for text in [
            "thanks @claude.",
            "thanks @claude,",
            "thanks @claude!",
            "is that right, @claude?",
            "(@claude)",
            "@claude: go",
            "@claude; go",
            "@claude's turn",
            "\"@claude\"",
            "wait for @claude...",
            "*@claude*",
            "see @claude_",
            "ask @claude-",
            "@claude\nnext line",
        ] {
            assert_eq!(targets(text, &room()), ["claude"], "{text:?}");
        }
        assert_eq!(
            targets("ping @a.b. and @Dana.K, now", &room()),
            ["a.b", "Dana.K"]
        );
        assert_eq!(targets("@claude,@codex", &room()), ["claude", "codex"]);
    }

    #[test]
    fn requires_the_whole_name() {
        assert!(targets("@claude-code @claudette @claude.ai @claude_2", &room()).is_empty());
        assert!(targets("@build @a @dana", &room()).is_empty());
        assert!(targets("@claudeé", &room()).is_empty());
    }

    #[test]
    fn prefers_the_longest_member_name() {
        let names = members(&["a", "a.b", "a.b-"]);
        assert_eq!(targets("@a.b-", &names), ["a.b-"]);
        assert_eq!(targets("@a.b.", &names), ["a.b"]);
        assert_eq!(targets("@a.", &names), ["a"]);
    }

    #[test]
    fn ignores_emails() {
        for text in [
            "mail me at bob@claude",
            "bob@claude.example.com",
            "first.last+tag@codex",
            "under_@claude",
            "dash-@claude",
            "é@claude",
            "@claude@example.com",
            "reply to claude@codex.dev please",
        ] {
            assert!(targets(text, &room()).is_empty(), "{text:?}");
        }
        assert_eq!(
            targets("bob@example.com says hi to @codex", &room()),
            ["codex"]
        );
    }

    #[test]
    fn ignores_unknown_agents() {
        assert!(targets("@nobody and @everyone and @here", &room()).is_empty());
        assert_eq!(targets("@nobody @codex", &room()), ["codex"]);
        assert!(targets("@claude", &[]).is_empty());
    }

    #[test]
    fn needs_an_explicit_at_sign() {
        assert!(targets("claude and codex should talk", &room()).is_empty());
        assert!(targets("", &room()).is_empty());
        assert!(targets("@", &room()).is_empty());
        assert!(targets("@ claude", &room()).is_empty());
        assert!(targets("@.", &room()).is_empty());
    }

    #[test]
    fn tolerates_odd_input() {
        assert_eq!(targets("@@claude", &room()), ["claude"]);
        assert_eq!(targets("안녕 @claude 님", &room()), ["claude"]);
        assert_eq!(targets("→@codex←", &room()), ["codex"]);
        assert_eq!(targets("end.@claude", &room()), ["claude"]);
        // An empty member name can never be addressed.
        assert!(targets("@ @. @-", &members(&[""])).is_empty());
        // Members differing only in case resolve to the first listed.
        assert_eq!(targets("@BOB", &members(&["Bob", "bob"])), ["Bob"]);
    }
}
