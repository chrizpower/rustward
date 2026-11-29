use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Repository {
    pub source: String,
    pub branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
}

pub(crate) fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl Repository {
    pub(crate) fn valid(&self) -> bool {
        super::valid_credential_name(&self.source)
            && valid_branch(&self.branch)
            && self
                .directory
                .as_ref()
                .is_none_or(|path| valid_directory(path))
    }
}

pub(crate) fn valid_directory(path: &str) -> bool {
    path.len() <= 4096
        && path.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && !part.eq_ignore_ascii_case(".git")
                && !part.contains(['\\', '\0'])
        })
}

pub(crate) fn valid_branch(name: &str) -> bool {
    !matches!(name, "HEAD" | "@")
        && !name.starts_with('-')
        && !name.starts_with("refs/")
        && !name.ends_with('.')
        && name.len() <= 255
        && !name.contains("..")
        && !name.contains("@{")
        && name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
        && name
            .bytes()
            .all(|b| b > b' ' && b != 127 && !b"~^:?*[\\".contains(&b))
}
