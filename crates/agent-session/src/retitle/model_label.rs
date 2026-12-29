use std::collections::HashSet;

pub(super) fn observable_model_label(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    !label.is_empty()
        && label.len() <= 128
        && label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b':'))
        && ![
            "sk-", "bearer", "api_key", "apikey", "password", "token", "secret",
        ]
        .iter()
        .any(|forbidden| lower.contains(forbidden))
        && !credential_shaped_label(label)
}

fn credential_shaped_label(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    if [
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix))
    {
        return true;
    }
    if label.starts_with("AKIA")
        && label.len() >= 20
        && label
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    {
        return true;
    }
    let jwt_segments = label.split('.').collect::<Vec<_>>();
    if jwt_segments.len() == 3
        && label.len() >= 40
        && jwt_segments.iter().all(|segment| {
            segment.len() >= 8
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        })
    {
        return true;
    }
    if label.len() < 32
        || !label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return false;
    }
    let has_lower = label.bytes().any(|byte| byte.is_ascii_lowercase());
    let has_upper = label.bytes().any(|byte| byte.is_ascii_uppercase());
    let has_digit = label.bytes().any(|byte| byte.is_ascii_digit());
    let unique = label.bytes().collect::<HashSet<_>>().len();
    unique >= 16 && usize::from(has_lower) + usize::from(has_upper) + usize::from(has_digit) >= 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gitlab_token_prefix_is_omitted_even_for_short_model_labels() {
        assert!(!observable_model_label("glpat-fixture"));
        assert!(!observable_model_label("GlPaT-fixture"));
        assert!(observable_model_label("fixture-model"));
    }
}
