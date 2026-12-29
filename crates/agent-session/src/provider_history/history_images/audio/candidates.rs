use super::*;

// Only decode shell quoting on an absolute path. Prose elsewhere in the
// message can contain unmatched apostrophes and must never be shell-parsed.
fn quoted(mut rest: &str) -> Option<(String, &str)> {
    let mut path = String::new();
    loop {
        let (chunk, tail) = rest.split_once('\'')?;
        path.push_str(chunk);
        if let Some(next) = tail
            .strip_prefix("\\''")
            .or_else(|| tail.strip_prefix("\"'\"'"))
        {
            path.push('\'');
            rest = next;
        } else {
            return Some((path, tail));
        }
    }
}

pub(super) fn candidates(mut text: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    while !text.is_empty() && paths.len() < MAX_AUDIO {
        text = text.trim_start();
        let path = if text.starts_with("'/")
            && let Some((path, tail)) = quoted(&text[1..])
        {
            text = tail;
            PathBuf::from(path)
        } else {
            let end = text.find(char::is_whitespace).unwrap_or(text.len());
            let token = &text[..end];
            text = &text[end..];
            if !token.starts_with('/') {
                continue;
            }
            PathBuf::from(token.trim_end_matches([',', ';', '.', ')', ']']))
        };
        // Path equality collapses redundant separators and '.' components.
        // Do not resolve untrusted paths on disk. The no-follow walk below
        // admits only normal components, so admitted names have no aliases.
        if path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| {
                ["ogg", "oga", "opus", "m4a", "mp3", "wav"]
                    .iter()
                    .any(|v| ext.eq_ignore_ascii_case(v))
            })
            && !paths.contains(&path)
        {
            paths.push(path);
        }
    }
    paths
}
