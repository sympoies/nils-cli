fn valid_reference_number(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('0')
        && value.len() <= 10
        && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn valid_repo_label(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    (2..=64).contains(&value.len())
        && value == lower
        && !matches!(
            lower.as_str(),
            "and"
                | "or"
                | "the"
                | "for"
                | "with"
                | "in"
                | "on"
                | "to"
                | "by"
                | "of"
                | "at"
                | "as"
                | "fix"
                | "review"
                | "implement"
                | "update"
                | "close"
                | "issue"
                | "issues"
                | "pr"
                | "pull"
                | "request"
        )
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphabetic())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

pub(super) fn valid_work_reference(value: &str) -> bool {
    if let Some(number) = value.strip_prefix('#') {
        return valid_reference_number(number);
    }
    value
        .split_once(" #")
        .is_some_and(|(repo, number)| valid_repo_label(repo) && valid_reference_number(number))
}

pub(super) fn display_work_references(cwd: &str, references: &[String]) -> Vec<String> {
    let local_repo = crate::repo_name_from_cwd(cwd);
    references
        .iter()
        .map(|reference| {
            reference
                .split_once(" #")
                .filter(|(repo, _)| local_repo.as_deref() == Some(*repo))
                .map_or_else(|| reference.clone(), |(_, number)| format!("#{number}"))
        })
        .collect()
}

fn url_reference(word: &str) -> Option<String> {
    let url = word.strip_prefix("https://")?;
    let (host, path) = url.split(['?', '#']).next()?.split_once('/')?;
    if host.is_empty() || host.contains('@') {
        return None;
    }
    if let Some((project, suffix)) = path.rsplit_once("/-/") {
        let number = suffix
            .strip_prefix("issues/")?
            .trim_end_matches(['.', ',', ';', ':', ')', ']', '>', '!']);
        let project =
            crate::coordination::context::canonical_repository(project.to_string()).ok()?;
        let repo = project.rsplit('/').next()?;
        return (valid_repo_label(repo)
            && !super::credential_shaped(repo)
            && valid_reference_number(number))
        .then(|| format!("{repo} #{number}"));
    }
    let path = word.strip_prefix("https://github.com/")?;
    let parts = path
        .trim_end_matches(|character: char| !character.is_ascii_digit())
        .split('/')
        .collect::<Vec<_>>();
    (parts.len() >= 4
        && matches!(parts[2], "issues" | "pull")
        && valid_repo_label(parts[1])
        && valid_reference_number(parts[3]))
    .then(|| format!("{} #{}", parts[1], parts[3]))
}

fn bare_reference(words: &[&str], index: usize) -> Option<String> {
    let word = words[index];
    let token =
        word.trim_matches(|character: char| !character.is_ascii_alphanumeric() && character != '#');
    let number = token.strip_prefix('#')?;
    if !valid_reference_number(number) {
        return None;
    }
    let repo = index
        .checked_sub(1)
        .and_then(|previous| words.get(previous))
        .map(|previous| {
            previous.trim_matches(|character: char| {
                !character.is_ascii_alphanumeric()
                    && character != '-'
                    && character != '_'
                    && character != '.'
            })
        })
        // An adjacent ordinary word is not evidence of a repository.
        // Punctuation makes the compact form unambiguous; plain repo
        // names remain available through an explicit issue URL.
        .filter(|previous| {
            valid_repo_label(previous)
                && previous
                    .bytes()
                    .any(|byte| matches!(byte, b'-' | b'_' | b'.'))
        });
    Some(repo.map_or_else(|| format!("#{number}"), |repo| format!("{repo} #{number}")))
}

pub(super) fn extract_work_references(value: &str) -> Vec<String> {
    let mut references = Vec::new();
    let words = value.split_whitespace().collect::<Vec<_>>();
    for (index, word) in words.iter().enumerate() {
        if let Some(reference) = url_reference(word).or_else(|| bare_reference(&words, index))
            && !references.contains(&reference)
        {
            references.push(reference);
            if references.len() == 2 {
                break;
            }
        }
    }
    references
}
