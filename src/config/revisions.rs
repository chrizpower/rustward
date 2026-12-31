use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use toml::Value;

use super::{
    ArgumentSource, Config, Delivery, InputType, Schedule, Scope, TaskDefinition, validate_tasks,
};

#[derive(Debug)]
pub(super) struct Revisions {
    tasks: Vec<(String, [u8; 32])>,
    #[cfg(any(target_os = "linux", test))]
    schedules: Vec<(croner::Cron, [u8; 32])>,
    complete: [u8; 32],
}

impl Config {
    pub(crate) fn admission_snapshot(&self, task_id: &str) -> (&str, &str, &[u8; 32], &[u8; 32]) {
        let index = self
            .tasks
            .binary_search_by_key(&task_id, |task| task.id.as_str())
            .unwrap();
        let (instructions, revision) = &self.revisions.tasks[index];
        (
            &self.tasks[index].label,
            instructions,
            revision,
            &self.revisions.complete,
        )
    }

    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn schedules_with_rules(
        &self,
    ) -> impl Iterator<Item = (&Schedule, &(croner::Cron, [u8; 32]))> {
        self.schedules.iter().zip(&self.revisions.schedules)
    }

    #[cfg(test)]
    pub(crate) fn schedule_revision(&self, id: &str) -> &[u8; 32] {
        let index = self
            .schedules
            .binary_search_by_key(&id, Schedule::id)
            .unwrap();
        &self.revisions.schedules[index].1
    }
}

impl Revisions {
    pub(super) fn new(tasks: &[TaskDefinition], schedules: &[Schedule]) -> Self {
        let mut set = Revision::new(b"rustward-configuration-v3");
        set.count(tasks.len());
        let mut definitions = Vec::with_capacity(tasks.len());
        for task in tasks {
            let revision = task_revision(task);
            set.text(&task.id);
            set.text(&task.label);
            set.0.update(revision);
            let mut instructions = serde_json::to_value(task).unwrap();
            instructions.as_object_mut().unwrap().remove("label");
            definitions.push((instructions.to_string(), revision));
        }
        set.count(schedules.len());
        #[cfg(any(target_os = "linux", test))]
        let mut rules = Vec::with_capacity(schedules.len());
        for schedule in schedules {
            let mut rule = Revision::new(b"rustward-schedule-v2");
            rule.text(schedule.id());
            rule.text(schedule.task());
            rule.text(schedule.cron());
            rule.count(schedule.inputs().len());
            for (id, value) in schedule.inputs() {
                rule.text(id);
                rule.scalar(value);
            }
            let revision = rule.finish();
            set.text(schedule.id());
            set.0.update(revision);
            #[cfg(any(target_os = "linux", test))]
            rules.push((schedule.matcher(), revision));
        }
        Self {
            tasks: definitions,
            #[cfg(any(target_os = "linux", test))]
            schedules: rules,
            complete: set.finish(),
        }
    }
}

pub(crate) fn archived_definition(
    task_id: &str,
    label: &str,
    instructions: serde_json::Value,
    revision: &[u8],
) -> Option<TaskDefinition> {
    let serde_json::Value::Object(mut fields) = instructions else {
        return None;
    };
    if fields
        .remove("id")
        .as_ref()
        .and_then(serde_json::Value::as_str)
        != Some(task_id)
        || fields.insert("label".into(), label.into()).is_some()
    {
        return None;
    }
    let mut normalized = serde_json::Value::Object(fields);
    let Ok(mut task) = TaskDefinition::deserialize(&normalized) else {
        return None;
    };
    task.id = task_id.into();
    normalized["id"] = task_id.into();
    (validate_tasks(std::slice::from_ref(&task)).is_ok()
        && serde_json::to_value(&task).unwrap() == normalized
        && task_revision(&task) == revision)
        .then_some(task)
}

impl TaskDefinition {
    pub(crate) fn set_historical_label(&mut self, label: &str) -> bool {
        if !super::valid_label(label) {
            return false;
        }
        label.clone_into(&mut self.label);
        true
    }

    pub(crate) fn matches_arguments(
        &self,
        inputs: &BTreeMap<String, Value>,
        arguments: &[String],
    ) -> bool {
        self.resolve_arguments(inputs)
            .is_ok_and(|resolved| resolved.eq(arguments.iter().map(String::as_str)))
    }
}

struct Revision(Sha256);

impl Revision {
    fn new(domain: &[u8]) -> Self {
        Self(Sha256::new_with_prefix(domain))
    }

    fn finish(self) -> [u8; 32] {
        self.0.finalize().into()
    }

    fn count(&mut self, n: usize) {
        self.0.update((n as u64).to_be_bytes());
    }

    fn text(&mut self, text: &str) {
        self.count(text.len());
        self.0.update(text.as_bytes());
    }

    fn optional<T>(&mut self, value: &Option<T>, encode: impl FnOnce(&mut Self, &T)) {
        self.0.update([u8::from(value.is_some())]);
        if let Some(value) = value {
            encode(self, value);
        }
    }

    fn scalar(&mut self, value: &Value) {
        match value {
            Value::String(text) => {
                self.0.update(b"s");
                self.text(text);
            }
            Value::Integer(number) => {
                self.0.update(b"i");
                self.0.update(number.to_be_bytes());
            }
            Value::Boolean(value) => self.0.update([b'b', u8::from(*value)]),
            _ => unreachable!("validated scalar input"),
        }
    }
}

fn task_revision(task: &TaskDefinition) -> [u8; 32] {
    let mut hash = Revision::new(b"rustward-definition-v3");
    hash.text(&task.id);
    hash.text(&task.executable);
    hash.optional(&task.python_environment, |h, name| h.text(name));
    hash.optional(&task.working_directory, |h, path| h.text(path));
    hash.optional(&task.repository, |h, repo| {
        h.text(&repo.source);
        h.text(&repo.branch);
        h.optional(&repo.directory, |h, path| h.text(path));
    });
    hash.optional(&task.credential, |h, credential| {
        h.text(&credential.name);
        h.0.update(match credential.scope {
            Scope::Task => b"t",
            Scope::Shared => b"s",
        });
        h.0.update(match credential.delivery {
            Delivery::File => b"f",
            Delivery::Stdin => b"s",
        });
    });
    hash.0.update(task.timeout_seconds.to_be_bytes());
    hash.0.update(task.cleanup_grace_seconds.to_be_bytes());
    hash.count(task.arguments.len());
    for argument in &task.arguments {
        match argument {
            ArgumentSource::Literal(value) => {
                hash.0.update(b"l");
                hash.text(&value.literal);
            }
            ArgumentSource::InputReference(reference) => {
                hash.0.update(b"r");
                hash.text(&reference.input);
            }
        }
    }
    hash.count(task.inputs.len());
    for input in &task.inputs {
        hash.text(&input.id);
        let kind = match input.kind {
            InputType::String => b's',
            InputType::Integer => b'i',
            InputType::Boolean => b'b',
        };
        hash.0.update([kind, u8::from(input.required)]);
        hash.optional(&input.default, Revision::scalar);
        hash.optional(&input.choices, |h, choices| {
            h.count(choices.len());
            for value in choices {
                h.scalar(value);
            }
        });
    }
    hash.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::load;
    use std::fs;

    const TASK: &str = r#"
label = "Résumé"
executable = "tool"
python_environment = "venv"
repository = { source = "ops", branch = "stable/v2", directory = "tools" }
credential = { name = "vault", delivery = "stdin" }
timeout_seconds = 75
cleanup_grace_seconds = 11
arguments = [{input = "n"}, {literal = ""}, {literal = "é "}, {input = "n"}]
inputs = [
    {id = "n", type = "integer", default = -9223372036854775808, choices = [-9223372036854775808, 9223372036854775807]},
    {id = "text", type = "string", default = "日本語"},
    {id = "ok", type = "boolean"}
]
"#;

    #[test]
    fn choices_keep_their_order_and_reject_duplicates_of_each_type() {
        let mut task: TaskDefinition = toml::from_str(TASK).unwrap();
        task.id = "report".into();
        let mut numbers = vec![Value::Integer(i64::MIN)];
        numbers.extend((1..=5000).map(Value::Integer));
        task.inputs[0].choices = Some(numbers);
        task.inputs[1].choices = Some(vec!["日本語".into(), "日本".into()]);
        task.inputs[2].choices = Some(vec![false.into(), true.into()]);
        validate_tasks(std::slice::from_ref(&task)).unwrap();
        let revision = task_revision(&task);
        task.inputs[0].choices.as_mut().unwrap().reverse();
        validate_tasks(std::slice::from_ref(&task)).unwrap();
        assert_ne!(task_revision(&task), revision);
        for i in 0..task.inputs.len() {
            let choices = task.inputs[i].choices.as_mut().unwrap();
            choices.push(choices[0].clone());
            assert!(
                validate_tasks(std::slice::from_ref(&task))
                    .unwrap_err()
                    .contains("duplicate choice")
            );
            task.inputs[i].choices.as_mut().unwrap().pop();
        }
    }

    #[test]
    fn credential_selection_and_label_affect_the_expected_revisions() {
        let selection = |source: &str| {
            let mut task: TaskDefinition = toml::from_str(source).unwrap();
            task.id = "report".into();
            validate_tasks(std::slice::from_ref(&task)).unwrap();
            Revisions::new(&[task], &[])
        };
        let original = selection(TASK);
        let credential = r#"credential = { name = "vault", delivery = "stdin" }"#;
        let explicit = TASK.replace(
            credential,
            "credential = { scope = 'task', delivery = 'stdin', name = 'vault' }",
        );
        let default_scope = selection(&explicit);
        assert_eq!(default_scope.tasks, original.tasks);
        assert_eq!(default_scope.complete, original.complete);
        let renamed = selection(&TASK.replace("Résumé", "Daily report"));
        assert_eq!(renamed.tasks, original.tasks);
        assert_ne!(renamed.complete, original.complete);

        for source in [
            TASK.replace(credential, ""),
            TASK.replace("vault", "key"),
            explicit.replace("'task'", "'shared'"),
            TASK.replace("stdin", "file"),
            TASK.replace("stable/v2", "stable/v3"),
            TASK.replace("timeout_seconds = 75", "timeout_seconds = 70"),
        ] {
            let changed = selection(&source);
            assert_ne!(changed.tasks[0].1, original.tasks[0].1);
            assert_ne!(changed.complete, original.complete);
        }
    }

    #[test]
    fn typed_revision_vectors_and_historical_arguments() {
        let root = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let path = root.path();
        fs::create_dir_all(path.join("tasks/batch")).unwrap();
        fs::create_dir(path.join("schedules")).unwrap();
        fs::write(
            path.join("rustward.toml"),
            format!(
                "{}\n[repository_sources]\nops='{}'",
                include_str!("../../examples/rustward.toml"),
                "0".repeat(64)
            ),
        )
        .unwrap();
        fs::write(
            path.join("tasks/synthetic-report.toml"),
            include_str!("../../examples/tasks/synthetic-report.toml"),
        )
        .unwrap();
        let report = path.join("tasks/batch/report.toml");
        fs::write(&report, TASK).unwrap();
        let rule = path.join("schedules/daily.toml");
        let schedule = "task = 'batch/report'\ncron = ' 0  2 * * 1-5 '\ninputs = {text = ' café', ok = true, n = 9223372036854775807}";
        fs::write(&rule, schedule).unwrap();
        let config = load(path.join("rustward.toml")).unwrap();
        let id = "batch/report";
        let (label, instructions, task, set) = config.admission_snapshot(id);
        assert_eq!(
            hex::encode(task),
            "5ad5831aa5b3dc14d3d9e3cee0b92bad16b04949828f9e44ff776925153c9fe8"
        );
        assert_eq!(
            hex::encode(set),
            "660abd0305c409583c65c06919462b1f63fa40b29c14dd8d57813fea7362fe56"
        );
        assert_eq!(
            hex::encode(config.schedule_revision("daily")),
            "ad9cc3c946cc4d543f4f4bd01d515b9cca8c4b4962c0a657bf1bc30f1fad1596"
        );

        let inputs = config.schedules()[0].inputs();
        let args = config.arguments(id, inputs).unwrap();
        assert_eq!(
            args,
            ["9223372036854775807", "", "é ", "9223372036854775807"]
        );
        let size = serde_json::to_vec(&args).unwrap().len();
        assert_eq!(
            config.bounded_arguments(id, inputs, size - 1).unwrap(),
            None
        );
        assert_eq!(
            config.bounded_arguments(id, inputs, size).unwrap(),
            Some(args.clone())
        );
        let definition = |document: &str| {
            archived_definition(id, label, serde_json::from_str(document).unwrap(), task)
        };
        let valid = |document: &str| {
            definition(document).is_some_and(|t| t.matches_arguments(inputs, &args))
        };
        assert!(valid(instructions));
        assert!(valid(&instructions.replace(',', ",\n")));
        let archived = definition(instructions).unwrap();
        assert!(!archived.matches_arguments(&BTreeMap::new(), &args));
        assert!(!archived.matches_arguments(inputs, &args[..3]));
        for (key, value) in [
            ("label", serde_json::json!("changed")),
            ("working_directory", serde_json::Value::Null),
            ("id", serde_json::json!("other")),
            ("timeout_seconds", serde_json::json!(45)),
            (
                "credential",
                serde_json::json!({"name":"vault","delivery":"file"}),
            ),
        ] {
            let mut fields: serde_json::Value = serde_json::from_str(instructions).unwrap();
            fields[key] = value;
            assert!(!valid(&fields.to_string()), "{key}");
        }
        let mut missing: serde_json::Value = serde_json::from_str(instructions).unwrap();
        missing["inputs"][0]
            .as_object_mut()
            .unwrap()
            .remove("required");
        assert!(!valid(&missing.to_string()));

        fs::write(&rule, schedule.replace("true", "false")).unwrap();
        let changed = load(path.join("rustward.toml")).unwrap();
        assert_ne!(
            changed.schedule_revision("daily"),
            config.schedule_revision("daily")
        );
        assert_ne!(changed.admission_snapshot(id).3, set);
        assert_eq!(changed.admission_snapshot(id).2, task);

        fs::write(&rule, schedule).unwrap();
        fs::write(
            &report,
            TASK.replace("delivery", "scope = 'shared', delivery"),
        )
        .unwrap();
        let service = path.join("rustward.toml");
        let shared = load(&service).unwrap();
        let (_, saved, revision, complete) = shared.admission_snapshot(id);
        assert_eq!(
            hex::encode(revision),
            "e9a0fe9891f3eef0a064a625da811dfa1f2d27d1ef628cb5180c261410633803"
        );
        assert_eq!(
            hex::encode(complete),
            "b9145fa51826fa82b78e6a961565e76cfdef334df97a3b29d26d295a398f8ea0"
        );
        assert!(!valid(saved));
        assert_eq!(
            shared.schedule_revision("daily"),
            config.schedule_revision("daily")
        );
        let settings = fs::read_to_string(&service).unwrap();
        fs::write(
            &service,
            format!("{settings}\n[credentials.vault]\ntasks=['{id}']"),
        )
        .unwrap();
        let permitted = load(&service).unwrap();
        assert_eq!(
            permitted.admission_snapshot(id),
            shared.admission_snapshot(id)
        );
    }
}
