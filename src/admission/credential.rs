use super::Error;
use crate::config::{Credential, Delivery, valid_credential_name};
use serde::Deserialize;

#[derive(Deserialize)]
pub(crate) struct Snapshot {
    credential: Option<Credential>,
    #[serde(rename = "credential_file")]
    legacy_file: Option<String>,
    #[serde(rename = "credential_pipe")]
    legacy_pipe: Option<String>,
}

impl Snapshot {
    pub(crate) fn resolve(self) -> Result<Option<Credential>, Error> {
        let credential = match (self.credential, self.legacy_file, self.legacy_pipe) {
            (None, None, None) => return Ok(None),
            (Some(value), None, None) => value,
            (None, Some(name), None) => Credential {
                name,
                scope: crate::config::Scope::Task,
                delivery: Delivery::File,
            },
            (None, None, Some(name)) => Credential {
                name,
                scope: crate::config::Scope::Task,
                delivery: Delivery::Stdin,
            },
            _ => return Err(Error::Storage),
        };
        if !valid_credential_name(&credential.name) {
            return Err(Error::Storage);
        }
        Ok(Some(credential))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previous_snapshots_keep_their_delivery_method() {
        for (field, delivery) in [
            ("credential_file", Delivery::File),
            ("credential_pipe", Delivery::Stdin),
        ] {
            let snapshot: Snapshot = serde_json::from_value(serde_json::json!({
                "executable": "/program", (field): "vault"
            }))
            .unwrap();
            let saved = snapshot.resolve().unwrap().unwrap();
            assert_eq!(saved.name, "vault");
            assert_eq!(saved.delivery, delivery);
            assert_eq!(saved.scope, crate::config::Scope::Task);
        }
    }

    #[test]
    fn conflicting_snapshot_fields_cannot_select_a_delivery_method() {
        for data in [
            r#"{"credential_file":"key","credential_pipe":"key"}"#,
            r#"{"credential_pipe":"key","credential":{"name":"key","delivery":"file"}}"#,
            r#"{"credential_file":"../key"}"#,
        ] {
            let snapshot: Snapshot = serde_json::from_str(data).unwrap();
            assert!(matches!(snapshot.resolve(), Err(Error::Storage)));
        }
    }
}
