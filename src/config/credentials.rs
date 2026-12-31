use super::{TaskDefinition, valid_credential_name};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Scope {
    #[default]
    Task,
    Shared,
}

impl Scope {
    pub(super) fn is_task(&self) -> bool {
        *self == Self::Task
    }
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(try_from = "BTreeMap<String, Vec<String>>")]
struct Access {
    tasks: BTreeSet<String>,
}

impl TryFrom<BTreeMap<String, Vec<String>>> for Access {
    type Error = &'static str;

    fn try_from(mut fields: BTreeMap<String, Vec<String>>) -> Result<Self, Self::Error> {
        let Some(ids) = fields.remove("tasks").filter(|_| fields.is_empty()) else {
            return Err("a shared credential requires only a tasks list");
        };
        let count = ids.len();
        let tasks: BTreeSet<_> = ids.into_iter().collect();
        if tasks.len() != count {
            return Err("duplicate task in shared credential access list");
        }
        Ok(Self { tasks })
    }
}

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub(crate) struct Credentials(BTreeMap<String, Access>);

impl Credentials {
    pub(super) fn validate(&self, tasks: &[TaskDefinition]) -> Result<(), String> {
        let ids: HashSet<_> = tasks.iter().map(|task| &task.id).collect();
        for (name, access) in &self.0 {
            if !valid_credential_name(name) {
                return Err("invalid shared credential name".into());
            }
            for id in &access.tasks {
                if !ids.contains(id) {
                    return Err(format!("credential {name}: unknown task {id}"));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn permits(&self, name: &str, task: &str) -> bool {
        self.0
            .get(name)
            .is_some_and(|access| access.tasks.contains(task))
    }
}
