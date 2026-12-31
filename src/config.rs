use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use toml::Value;

mod credentials;
pub(crate) use credentials::{Credentials, Scope};
mod files;
pub(crate) mod repository;
pub use repository::Repository;
mod revisions;
pub(crate) use revisions::archived_definition;
mod schedule;
mod service;
#[cfg(target_os = "linux")]
pub(crate) use files::SERVICE_FILENAME_ERROR;
pub use files::load;
pub use schedule::Schedule;
pub use service::{
    Definitions, Email, Execution, Limits, Retention, RunResources, Service, Storage,
    SupervisorKind,
};

#[derive(Debug)]
pub struct Config {
    tasks: Vec<TaskDefinition>,
    schedules: Vec<Schedule>,
    service: Service,
    revisions: revisions::Revisions,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Credential {
    pub name: String,
    pub delivery: Delivery,
    #[serde(default, skip_serializing_if = "Scope::is_task")]
    pub scope: Scope,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Delivery {
    File,
    Stdin,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TaskDefinition {
    #[serde(skip_deserializing)]
    pub(crate) id: String,
    label: String,
    pub(crate) executable: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) python_environment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) working_directory: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) repository: Option<Repository>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "credential_table"
    )]
    pub(crate) credential: Option<Credential>,
    arguments: Vec<ArgumentSource>,
    inputs: Vec<InputDeclaration>,
    #[serde(default = "default_timeout")]
    pub(crate) timeout_seconds: u32,
    #[serde(default = "default_grace_period")]
    pub(crate) cleanup_grace_seconds: u32,
}

fn credential_table<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<Credential>, D::Error> {
    let fields = BTreeMap::<String, String>::deserialize(input)?;
    Credential::deserialize(serde::de::value::MapDeserializer::new(fields.into_iter())).map(Some)
}

fn default_timeout() -> u32 {
    3600
}
fn default_grace_period() -> u32 {
    30
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged)]
enum ArgumentSource {
    Literal(LiteralArgument),
    InputReference(InputReference),
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LiteralArgument {
    literal: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct InputReference {
    input: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct InputDeclaration {
    id: String,
    #[serde(rename = "type")]
    kind: InputType,
    #[serde(default)]
    required: bool,
    #[serde(default)]
    default: Option<Value>,
    #[serde(default)]
    choices: Option<Vec<Value>>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum InputType {
    String,
    Integer,
    Boolean,
}

impl InputDeclaration {
    fn validate_value(&self, value: &Value) -> Result<(), &'static str> {
        if !self.accepts_type(value) {
            return Err("value must match the input type and contain no NUL");
        }
        if self
            .choices
            .as_ref()
            .is_some_and(|choices| !choices.contains(value))
        {
            return Err("value is not a declared choice");
        }
        Ok(())
    }

    fn resolve<'a>(
        &'a self,
        submitted: Option<&'a Value>,
    ) -> Result<Option<&'a Value>, &'static str> {
        let value = submitted.or(self.default.as_ref());
        if let Some(value) = value {
            self.validate_value(value)?;
        } else if self.required {
            return Err("missing required input");
        }
        Ok(value)
    }

    fn accepts_type(&self, value: &Value) -> bool {
        match self.kind {
            InputType::String => value.as_str().is_some_and(|text| !text.contains('\0')),
            InputType::Integer => value.as_integer().is_some(),
            InputType::Boolean => value.as_bool().is_some(),
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && id.as_bytes()[0].is_ascii_lowercase()
}

pub(crate) fn valid_credential_name(name: &str) -> bool {
    name.len() <= 64 && valid_id(name)
}

pub(crate) fn valid_environment_name(name: &str) -> bool {
    name.len() <= 64 && valid_id(name)
}

pub(crate) fn valid_environment_executable(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

pub(crate) fn valid_definition_id(id: &str) -> bool {
    id.split('/').all(valid_id)
}

fn valid_path(path: &str) -> bool {
    Path::new(path).is_absolute() && !path.contains('\0')
}

fn valid_label(label: &str) -> bool {
    !label.trim().is_empty() && !label.contains('\0')
}

fn validate_tasks(tasks: &[TaskDefinition]) -> Result<(), String> {
    let mut task_ids = HashSet::new();
    for task in tasks {
        let fail = |message: &str| format!("task {}: {message}", task.id);
        if !valid_definition_id(&task.id) {
            return Err(fail("invalid task ID"));
        }
        if !task_ids.insert(&task.id) {
            return Err(fail("duplicate task ID"));
        }
        if !valid_label(&task.label) {
            return Err(fail("label must contain text without NUL"));
        }
        if let Some(repository) = &task.repository
            && (!repository.valid() || task.working_directory.is_some())
        {
            return Err(fail("invalid repository or conflicting working_directory"));
        }
        if let Some(name) = &task.python_environment {
            if !valid_environment_name(name) || !valid_environment_executable(&task.executable) {
                return Err(fail(
                    "invalid Python environment name or executable filename",
                ));
            }
        } else if !valid_path(&task.executable) {
            return Err(fail("executable must be an absolute path without NUL"));
        }
        if task.repository.is_none() && !task.working_directory.as_deref().is_some_and(valid_path) {
            return Err(fail(
                "working_directory must be an absolute path without NUL",
            ));
        }
        if let Some(credential) = &task.credential
            && !valid_credential_name(&credential.name)
        {
            return Err(fail(
                "credential.name must be a lowercase name of at most 64 bytes",
            ));
        }
        if task.timeout_seconds == 0 || task.cleanup_grace_seconds == 0 {
            return Err(fail(
                "timeout_seconds and cleanup_grace_seconds must be positive",
            ));
        }
        let mut input_ids = HashSet::new();
        for input in &task.inputs {
            let input_fail = |message: &str| fail(&format!("input {}: {message}", input.id));
            if !valid_id(&input.id) || !input_ids.insert(&input.id) {
                return Err(input_fail("invalid or duplicate input ID"));
            }
            if let Some(choices) = &input.choices {
                if choices.is_empty() || choices.iter().any(|value| !input.accepts_type(value)) {
                    return Err(input_fail(
                        "choices must be nonempty and match the input type",
                    ));
                }
                let mut seen = HashSet::with_capacity(choices.len());
                for value in choices {
                    if !seen.insert((value.as_str(), value.as_integer(), value.as_bool())) {
                        return Err(input_fail("duplicate choice"));
                    }
                }
            }
            if let Some(default) = &input.default
                && input.validate_value(default).is_err()
            {
                return Err(input_fail("invalid default"));
            }
        }
        for argument in &task.arguments {
            match argument {
                ArgumentSource::Literal(value) if value.literal.contains('\0') => {
                    return Err(fail("literal argument contains NUL"));
                }
                ArgumentSource::InputReference(reference) => {
                    let Some(input) = task.inputs.iter().find(|input| input.id == reference.input)
                    else {
                        return Err(fail("argument references an undeclared input"));
                    };
                    if !input.required && input.default.is_none() {
                        return Err(fail("referenced input must be required or have a default"));
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[derive(Serialize)]
pub(crate) struct TaskCard<'a> {
    pub id: &'a str,
    pub label: &'a str,
    has_inputs: bool,
}

impl Config {
    pub(crate) fn repository_policy(&self, task_id: &str) -> Option<&str> {
        let repo = self
            .tasks
            .iter()
            .find(|task| task.id == task_id)?
            .repository
            .as_ref()?;
        self.service
            .repository_sources
            .get(&repo.source)
            .map(String::as_str)
    }

    /// Each argument entry produces one argument, including repeated input references.
    /// Missing inputs use defaults. Errors omit submitted inputs.
    pub fn arguments(
        &self,
        task_id: &str,
        submitted_inputs: &BTreeMap<String, Value>,
    ) -> Result<Vec<String>, String> {
        Ok(self
            .resolve_arguments(task_id, submitted_inputs)?
            .map(Cow::into_owned)
            .collect())
    }

    pub(crate) fn bounded_arguments(
        &self,
        task_id: &str,
        submitted_inputs: &BTreeMap<String, Value>,
        max_bytes: usize,
    ) -> Result<Option<Vec<String>>, String> {
        let resolved = self.resolve_arguments(task_id, submitted_inputs)?;
        let Some(mut remaining) = max_bytes.checked_sub(2) else {
            return Ok(None);
        };
        let mut arguments = Vec::new();
        let mut encoded = Vec::new();
        for value in resolved {
            if value.len() > remaining {
                return Ok(None);
            }
            encoded.clear();
            serde_json::to_writer(&mut encoded, value.as_ref()).unwrap();
            let bytes = encoded.len() + usize::from(!arguments.is_empty());
            let Some(left) = remaining.checked_sub(bytes) else {
                return Ok(None);
            };
            remaining = left;
            arguments.push(value.into_owned());
        }
        Ok(Some(arguments))
    }

    fn resolve_arguments<'a>(
        &'a self,
        task_id: &str,
        submitted_inputs: &'a BTreeMap<String, Value>,
    ) -> Result<impl Iterator<Item = Cow<'a, str>>, String> {
        let task = self
            .tasks
            .iter()
            .find(|task| task.id == task_id)
            .ok_or_else(|| format!("task {task_id}: unknown task ID"))?;
        task.resolve_arguments(submitted_inputs)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn task_cards(&self) -> impl Iterator<Item = TaskCard<'_>> {
        self.tasks.iter().map(|task| TaskCard {
            id: &task.id,
            label: &task.label,
            has_inputs: !task.inputs.is_empty(),
        })
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn task_view(
        &self,
        id: &str,
        include_definition: bool,
    ) -> Option<serde_json::Value> {
        let task = self.tasks.iter().find(|task| task.id == id)?;
        let inputs: Vec<_> = task.inputs.iter().map(|input| {
            let display = |value: &Value| match value {
                Value::Integer(number) => serde_json::Value::String(number.to_string()),
                _ => serde_json::json!(value),
            };
            serde_json::json!({"id":input.id,"type":input.kind,"required":input.required,
                "default":input.default.as_ref().map(display),
                "choices":input.choices.as_ref().map(|values| values.iter().map(display).collect::<Vec<_>>())})
        }).collect();
        let mut view = serde_json::json!({"id":task.id,"label":task.label,"inputs":inputs});
        if include_definition {
            view["definition"] = serde_json::json!({
                "executable": task.executable,
                "working_directory": task.working_directory,
                "repository": task.repository,
                "credential": task.credential,
                "arguments": task.arguments,
                "timeout": {"seconds": task.timeout_seconds, "matches_default": task.timeout_seconds == default_timeout()},
                "cleanup_grace": {"seconds": task.cleanup_grace_seconds, "matches_default": task.cleanup_grace_seconds == default_grace_period()},
            });
            if let Some(name) = &task.python_environment {
                view["definition"]["python_environment"] = serde_json::json!(name);
            }
        }
        Some(view)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn input_errors(
        &self,
        id: &str,
        submitted_inputs: &BTreeMap<String, Value>,
    ) -> BTreeMap<String, &'static str> {
        let Some(task) = self.tasks.iter().find(|task| task.id == id) else {
            return BTreeMap::new();
        };
        task.inputs
            .iter()
            .filter_map(|input| {
                let error = input.resolve(submitted_inputs.get(&input.id)).err()?;
                let message = match error {
                    "missing required input" => "Enter a value.",
                    "value is not a declared choice" => "Select one of the available values.",
                    _ => "Enter a value of the required type without any NUL characters.",
                };
                Some((input.id.clone(), message))
            })
            .collect()
    }

    pub fn service(&self) -> &Service {
        &self.service
    }

    pub fn schedules(&self) -> &[Schedule] {
        &self.schedules
    }

    pub fn task_ids(&self) -> impl Iterator<Item = &str> {
        self.tasks.iter().map(|task| task.id.as_str())
    }

    pub fn task_count(&self) -> usize {
        self.tasks.len()
    }
}

impl TaskDefinition {
    fn resolve_arguments<'a>(
        &'a self,
        submitted_inputs: &'a BTreeMap<String, Value>,
    ) -> Result<impl Iterator<Item = Cow<'a, str>>, String> {
        let input_values = self.validate_submitted_inputs(submitted_inputs)?;
        Ok(self.arguments.iter().map(move |argument| match argument {
            ArgumentSource::Literal(value) => Cow::Borrowed(value.literal.as_str()),
            ArgumentSource::InputReference(reference) => {
                match input_values[reference.input.as_str()] {
                    Value::String(text) => Cow::Borrowed(text.as_str()),
                    Value::Integer(number) => Cow::Owned(number.to_string()),
                    Value::Boolean(value) => Cow::Owned(value.to_string()),
                    _ => unreachable!("input values have validated scalar types"),
                }
            }
        }))
    }

    fn validate_submitted_inputs<'a>(
        &'a self,
        submitted_inputs: &'a BTreeMap<String, Value>,
    ) -> Result<BTreeMap<&'a str, &'a Value>, String> {
        let task_id = &self.id;
        for id in submitted_inputs.keys() {
            if !self.inputs.iter().any(|input| input.id == *id) {
                return Err(format!("task {task_id}: input {id}: undeclared input"));
            }
        }
        let mut input_values = BTreeMap::new();
        for input in &self.inputs {
            let fail = |message| format!("task {task_id}: input {}: {message}", input.id);
            if let Some(value) = input
                .resolve(submitted_inputs.get(&input.id))
                .map_err(fail)?
            {
                input_values.insert(input.id.as_str(), value);
            }
        }
        Ok(input_values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn task_cards_count_optional_inputs_even_without_argument_references() {
        let mut config = load("examples/rustward.toml").unwrap();
        config.tasks[0].arguments.clear();
        config.tasks[0].inputs = vec![toml::from_str("id='count'\ntype='integer'").unwrap()];
        assert!(config.task_cards().next().unwrap().has_inputs);
        config.tasks[0].inputs[0].default = Some(Value::Integer(2));
        assert!(config.task_cards().next().unwrap().has_inputs);
        config.tasks[0].inputs.clear();
        assert!(!config.task_cards().next().unwrap().has_inputs);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn task_view_preserves_repository_settings_and_exact_input_values() {
        let mut config = load("examples/rustward.toml").unwrap();
        config.tasks[0] = toml::from_str(
            r#"
label = "Repository report"
executable = "/synthetic/runtime/bin/report"
credential = {name = "report-key", delivery = "file"}
timeout_seconds = 75
arguments = [{input = "count"}, {literal = ""}, {input = "count"}]
inputs = [{id = "count", type = "integer", default = 9223372036854775807}]
[repository]
source = "operations"
branch = "release/stable"
directory = "reports"
"#,
        )
        .unwrap();
        config.tasks[0].id = "reports/repository".into();
        validate_tasks(&config.tasks).unwrap();
        let view = config.task_view("reports/repository", true).unwrap();
        let definition = &view["definition"];
        assert_eq!(view["inputs"][0]["default"], "9223372036854775807");
        assert_eq!(definition["working_directory"], serde_json::Value::Null);
        assert_eq!(
            definition["credential"],
            serde_json::json!({"name":"report-key","delivery":"file"})
        );
        assert_eq!(
            definition["repository"],
            serde_json::json!({"source":"operations","branch":"release/stable","directory":"reports"})
        );
        assert_eq!(
            definition["arguments"],
            serde_json::json!([{"input":"count"},{"literal":""},{"input":"count"}])
        );
        assert_eq!(
            definition["timeout"],
            serde_json::json!({"seconds":75,"matches_default":false})
        );
    }

    #[test]
    fn checks_complete_identity_uniqueness_and_components() {
        let task = |id: &str| {
            let mut task: TaskDefinition =
                toml::from_str(include_str!("../examples/tasks/synthetic-report.toml")).unwrap();
            task.id = id.into();
            task
        };
        assert!(validate_tasks(&[task("backup/report"), task("maintenance/report")]).is_ok());
        assert!(
            validate_tasks(&[task("backup/report"), task("backup/report")])
                .unwrap_err()
                .contains("duplicate task ID")
        );
        for id in [
            "", "/report", "report/", "a//b", "./a", "a/../b", "A/b", "a/b_c", "a\\b", "1a", "é",
        ] {
            assert!(
                validate_tasks(&[task(id)])
                    .unwrap_err()
                    .contains("invalid task ID"),
                "{id}"
            );
        }
    }
}
