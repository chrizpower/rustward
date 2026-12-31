use super::{BASELINE, Connection, Conversion, Error, Registry, Step, documents, storage};

mod conversion;

const COUNT: usize = 0;
const FORMAT: i64 = 0x52570003;

const SMALL: Step = Step {
    id: "test-index-1",
    format: BASELINE.format,
    sql: "CREATE INDEX run_label ON runs(task_label COLLATE NOCASE);",
    conversion: None,
    checksum: "07ade1ffbc5ae10b8dc2bd1ad993b3a60360f52945e27f8dd9da3d12d6e15da7",
};

const LARGE: Step = Step {
    id: "test-arguments-2",
    format: FORMAT,
    sql: "CREATE TRIGGER check_arguments BEFORE INSERT ON runs
          WHEN json_extract(NEW.arguments,'$.version') IS NOT 2 BEGIN
              SELECT RAISE(ABORT,'unsupported arguments');
          END;",
    conversion: Some(Conversion {
        source: include_str!("synthetic/conversion.rs"),
        apply: conversion::convert,
    }),
    checksum: "ba3b4fa1713fa84c336b650bf9d9468890a8cb10486dad1dad7d2fea1ade8003",
};

#[cfg(test)]
thread_local! {
    static STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(COUNT) };
}

#[cfg(test)]
pub(crate) fn with_synthetic_steps<T>(count: usize, run: impl FnOnce() -> T) -> T {
    struct Reset(usize);
    impl Drop for Reset {
        fn drop(&mut self) {
            STEPS.set(self.0);
        }
    }

    let _reset = Reset(STEPS.replace(count));
    run()
}

pub(super) fn registry() -> &'static Registry {
    static RELEASES: [Registry; 3] = [
        Registry::new(&[BASELINE]),
        Registry::new(&[BASELINE, SMALL]),
        Registry::new(&[BASELINE, SMALL, LARGE]),
    ];
    #[cfg(test)]
    let count = STEPS.get();
    #[cfg(not(test))]
    let count = COUNT;
    &RELEASES[count]
}

pub(in crate::admission) fn arguments(
    db: &Connection,
    text: &str,
    revision: &[u8; 32],
    runtime: &str,
) -> Result<Vec<String>, Error> {
    match db
        .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
        .map_err(storage)?
    {
        FORMAT => conversion::decode(text, revision, runtime),
        version if version == BASELINE.format => documents::decode(text),
        _ => Err(Error::UnsupportedSchema),
    }
}

pub(in crate::admission) fn encode_arguments(
    _: &Connection,
    text: String,
    revision: &[u8; 32],
    runtime: &str,
) -> Result<String, Error> {
    if registry().steps.last().unwrap().format == FORMAT {
        conversion::encode(&text, revision, runtime)
    } else {
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frozen_conversion_and_execution_identity() {
        let original = r#"{"version":1,"value":["-9223372036854775808","","é","9223372036854775807","日本語"]}"#;
        let expected = r#"{"version":2,"identity":"9de909e4ff48f6afc6df8601c6e73073d8f297fb686366e49848f0ee96377e19","value":["-9223372036854775808","","é","9223372036854775807","日本語"]}"#;
        let revision = std::array::from_fn(|i| i as u8);
        assert_eq!(
            conversion::encode(original, &revision, "runtime").unwrap(),
            expected
        );
        let arguments: Vec<String> = documents::decode(original).unwrap();
        assert_eq!(
            conversion::decode(expected, &revision, "runtime").unwrap(),
            arguments
        );
        for altered in [
            expected.replace("日本語", "日本"),
            expected.replace("\"\",\"é\"", "\"é\",\"\""),
            expected.replace("\"version\":2", "\"version\":2,\"version\":2"),
            expected.replace("\"version\":2", "\"version\":1"),
        ] {
            assert_eq!(
                conversion::decode(&altered, &revision, "runtime"),
                Err(Error::Storage)
            );
        }
        assert_eq!(
            conversion::decode(expected, &[0; 32], "runtime"),
            Err(Error::Storage)
        );
        for invalid in [
            r#"[1,[]]"#,
            r#"{"version":0,"value":[]}"#,
            r#"{"version":1,"value":[0]}"#,
        ] {
            assert_eq!(
                conversion::encode(invalid, &revision, "runtime"),
                Err(Error::Storage)
            );
        }
    }

    #[test]
    fn changed_sql_or_rust_source_invalidates_the_registry() {
        let mut changed = SMALL;
        changed.sql = "CREATE INDEX run_label ON runs(task_label);";
        assert_eq!(changed.checksum(), Err(Error::UnsupportedSchema));
        let mut changed = LARGE;
        changed.conversion.as_mut().unwrap().source = "";
        assert_eq!(changed.checksum(), Err(Error::UnsupportedSchema));
        let duplicate = Registry::new(&[BASELINE, BASELINE]);
        assert!(matches!(
            duplicate.expected(),
            Err(Error::UnsupportedSchema)
        ));
    }
}
