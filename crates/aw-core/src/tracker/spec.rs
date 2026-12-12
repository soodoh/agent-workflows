/// Fence-aware Markdown spec detection matching `agent-workflows` spec conventions
/// (with explicit `spec` tag opt-in).
///
/// An issue is classified as a spec if:
/// 1. Its labels include `"spec"` (case-insensitive opt-in), OR
/// 2. Outside fenced code blocks (backtick ```` ``` ```` or tilde `~~~`, respecting
///    fence character and length), its Markdown body contains:
///    - Both `## Problem Statement` and `## User Stories` headings, OR
///    - A `## Out of Scope` or `## Non-Goals` heading (case-insensitive, any suffix).
pub fn is_spec_issue(body_md: &str, labels: &[String]) -> bool {
    if labels.iter().any(|l| l.trim().eq_ignore_ascii_case("spec")) {
        return true;
    }
    is_spec_body(body_md)
}

/// Fence-aware Markdown body scanner for spec headings.
pub fn is_spec_body(body_md: &str) -> bool {
    let mut active_fence: Option<(char, usize)> = None;
    let mut has_problem_statement = false;
    let mut has_user_stories = false;

    for raw_line in body_md.lines() {
        let line = raw_line.trim_end_matches('\r');

        if let Some((fence_char, fence_len)) = active_fence {
            if is_closing_fence(line, fence_char, fence_len) {
                active_fence = None;
            }
            continue;
        }

        if let Some(opened) = parse_opening_fence(line) {
            active_fence = Some(opened);
            continue;
        }

        if let Some(heading_text) = parse_h2_heading(line) {
            let lower = heading_text.to_ascii_lowercase();
            if lower == "problem statement" {
                has_problem_statement = true;
            } else if lower == "user stories" {
                has_user_stories = true;
            } else if starts_with_heading_keyword(&lower, "out of scope")
                || starts_with_heading_keyword(&lower, "non-goals")
            {
                return true;
            }

            if has_problem_statement && has_user_stories {
                return true;
            }
        }
    }

    false
}

fn strip_up_to_three_leading_spaces(line: &str) -> Option<&str> {
    let bytes = line.as_bytes();
    let mut spaces = 0;
    while spaces < bytes.len() && bytes[spaces] == b' ' {
        spaces += 1;
        if spaces > 3 {
            return None;
        }
    }
    Some(&line[spaces..])
}

fn parse_opening_fence(line: &str) -> Option<(char, usize)> {
    let rest = strip_up_to_three_leading_spaces(line)?;
    let first = rest.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = rest.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return None;
    }
    let info = &rest[count..];
    // Per CommonMark, backtick fence info strings cannot contain backticks.
    if first == '`' && info.contains('`') {
        return None;
    }
    Some((first, count))
}

fn is_closing_fence(line: &str, fence_char: char, min_len: usize) -> bool {
    let Some(rest) = strip_up_to_three_leading_spaces(line) else {
        return false;
    };
    let count = rest.chars().take_while(|&c| c == fence_char).count();
    if count < min_len {
        return false;
    }
    rest[count..].trim().is_empty()
}

fn parse_h2_heading(line: &str) -> Option<&str> {
    let rest = strip_up_to_three_leading_spaces(line)?;
    let after_hashes = rest.strip_prefix("##")?;
    // Must be H2 (`## ` or `##\t`), not H3 (`###`).
    let first_after = after_hashes.chars().next()?;
    if first_after != ' ' && first_after != '\t' {
        return None;
    }
    let trimmed = after_hashes.trim();
    // Strip optional CommonMark closing `##` sequence preceded by whitespace.
    let stripped = match trimmed.trim_end_matches('#') {
        prefix if prefix.len() < trimmed.len() && prefix.ends_with([' ', '\t']) => prefix.trim(),
        _ => trimmed,
    };
    if stripped.is_empty() {
        None
    } else {
        Some(stripped)
    }
}

fn starts_with_heading_keyword(lower_heading: &str, keyword: &str) -> bool {
    if !lower_heading.starts_with(keyword) {
        return false;
    }
    let rest = &lower_heading[keyword.len()..];
    rest.is_empty()
        || rest
            .chars()
            .next()
            .is_some_and(|c| !c.is_ascii_alphanumeric())
}
