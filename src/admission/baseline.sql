CREATE TABLE installation (
    id INTEGER PRIMARY KEY CHECK(id=1),
    identity BLOB NOT NULL CHECK(length(identity)=32)
) STRICT;
CREATE TABLE schema_history (
    step TEXT PRIMARY KEY, checksum BLOB NOT NULL CHECK(length(checksum)=32)
) STRICT;
CREATE TABLE issuer (
    id INTEGER PRIMARY KEY CHECK(id=1),
    generation BLOB NOT NULL CHECK(length(generation)=32),
    secret BLOB NOT NULL CHECK(length(secret)=32),
    queue_limit INTEGER NOT NULL CHECK(queue_limit BETWEEN 0 AND 4294967295),
    closed INTEGER NOT NULL CHECK(closed IN (0,1))
) STRICT;
CREATE TABLE task_revisions (
    task_revision BLOB PRIMARY KEY CHECK(length(task_revision)=32),
    task_id TEXT NOT NULL,
    instructions TEXT NOT NULL CHECK(length(CAST(instructions AS BLOB))<=6291456),
    UNIQUE(task_revision,task_id)
) STRICT;
CREATE TRIGGER definition_immutable BEFORE UPDATE ON task_revisions BEGIN
    SELECT RAISE(ABORT,'immutable definition');
END;
CREATE TABLE runs (
    sequence INTEGER PRIMARY KEY AUTOINCREMENT CHECK(sequence>0),
    run_id TEXT NOT NULL UNIQUE CHECK(length(run_id)=64),
    task_id TEXT NOT NULL,
    task_label TEXT NOT NULL,
    task_revision BLOB NOT NULL,
    config_revision BLOB NOT NULL CHECK(length(config_revision)=32),
    submitted_inputs TEXT NOT NULL CHECK(length(CAST(submitted_inputs AS BLOB))<=393216),
    arguments TEXT NOT NULL CHECK(length(CAST(arguments AS BLOB))<=6291456),
    runtime_id TEXT NOT NULL CHECK(length(runtime_id) BETWEEN 1 AND 1024),
    repository_policy TEXT,
    phase TEXT NOT NULL, result TEXT,
    dispatched INTEGER NOT NULL DEFAULT 0 CHECK(dispatched IN (0,1)),
    admitted_at INTEGER NOT NULL, dispatched_at INTEGER, completed_at INTEGER,
    FOREIGN KEY(task_revision,task_id) REFERENCES task_revisions(task_revision,task_id),
    CHECK ((dispatched=0 AND ((phase='queued' AND result IS NULL) OR
           (phase='completed' AND result IS NOT NULL AND result='cancellation'))) OR
           (dispatched=1 AND ((phase IN ('launching','running') AND result IS NULL) OR
           (phase IN ('cleaning_up','completed') AND result IS NOT NULL AND
            result IN ('success','failure','interruption','cancellation','timeout')))))
) STRICT;
INSERT INTO sqlite_sequence(name,seq) VALUES('runs',0);
CREATE INDEX runs_unfinished ON runs(run_id) WHERE phase!='completed';
CREATE INDEX runs_definition ON runs(task_revision);
CREATE INDEX runs_queued ON runs(sequence,run_id) WHERE phase='queued';
CREATE INDEX runs_completed ON runs(completed_at,sequence) WHERE phase='completed';
CREATE TRIGGER release_definition AFTER DELETE ON runs BEGIN
    DELETE FROM task_revisions WHERE task_revision=OLD.task_revision
        AND NOT EXISTS (SELECT 1 FROM runs WHERE task_revision=OLD.task_revision)
        AND NOT EXISTS (SELECT 1 FROM acknowledgements WHERE task_revision=OLD.task_revision);
END;
CREATE VIEW run_details AS SELECT runs.*,
    CAST(json_set(json_extract(instructions,'$.value'),'$.label',task_label) AS BLOB) AS task_snapshot
    FROM runs JOIN task_revisions USING(task_revision,task_id);
CREATE TABLE admissions (
    request_key TEXT PRIMARY KEY CHECK(length(request_key)=194),
    fingerprint BLOB NOT NULL CHECK(length(fingerprint)=32),
    run_id TEXT NOT NULL UNIQUE CHECK(length(run_id)=64)
) STRICT;
CREATE TABLE dispatch_control (
    id INTEGER PRIMARY KEY CHECK(id=1), paused INTEGER NOT NULL CHECK(paused IN (0,1)),
    supervisor TEXT CHECK(supervisor IN ('systemd','native'))
) STRICT;
INSERT INTO dispatch_control VALUES (1,1,NULL);
CREATE TABLE launches (
    run_id TEXT PRIMARY KEY REFERENCES runs(run_id),
    start_state TEXT NOT NULL CHECK(start_state IN ('intent','accepted','rejected','conflict','uncertain')),
    invocation BLOB, control_group TEXT,
    exit_kind TEXT, exit_value INTEGER,
    cleanup_confirmed INTEGER NOT NULL DEFAULT 0 CHECK(cleanup_confirmed IN (0,1)),
    review_required INTEGER NOT NULL DEFAULT 0 CHECK(review_required IN (0,1)),
    log_bytes INTEGER NOT NULL CHECK(log_bytes>=0),
    stop_reason TEXT CHECK(stop_reason IN ('cancellation','timeout','capture','storage')),
    output_failed INTEGER NOT NULL DEFAULT 0 CHECK(output_failed IN (0,1)),
    evidence_version INTEGER NOT NULL DEFAULT 0
    CHECK(typeof(evidence_version)='integer' AND evidence_version>=0),
    launch_failure TEXT
    CHECK(launch_failure IN ('runtime_missing','runtime_invalid','runtime_changed',
        'runtime_unsafe','runtime_command','work_directory','work_storage')),
    capture_setup_failure TEXT
    CHECK(capture_setup_failure IN ('exists','storage','resources')),
    output_evidence TEXT CHECK(length(CAST(output_evidence AS BLOB))<=1048576),
    supervisor TEXT NOT NULL DEFAULT 'systemd'
    CHECK(supervisor IN ('systemd','native')),
    start_possible INTEGER NOT NULL DEFAULT 1
    CHECK(start_possible IN (0,1) AND
            (start_possible=1 OR (invocation IS NULL AND start_state IN ('intent','rejected')))),
    repository_commit TEXT,
    repository_manifest TEXT,
    repository_failure TEXT,
    python_environment_version TEXT,
    repository_diagnostic TEXT CHECK(length(CAST(repository_diagnostic AS BLOB))<=1048576),
    CHECK ((exit_kind IS NULL AND exit_value IS NULL) OR
           (exit_kind IS NOT NULL AND exit_kind IN ('code','signal') AND exit_value IS NOT NULL AND
            exit_value BETWEEN -2147483648 AND 2147483647)),
    CHECK((invocation IS NULL AND control_group IS NULL) OR
          (invocation IS NOT NULL AND length(invocation)=16 AND control_group IS NOT NULL))
) STRICT;
CREATE INDEX pending_reviews ON launches(run_id) WHERE review_required=1;
CREATE TRIGGER protect_review BEFORE DELETE ON launches WHEN OLD.review_required=1 BEGIN
    SELECT RAISE(ABORT,'review required');
END;
CREATE TABLE acknowledgements (
    task_revision BLOB NOT NULL REFERENCES task_revisions(task_revision),
    task_label TEXT NOT NULL,
    acknowledgement_id TEXT PRIMARY KEY NOT NULL,
    encoding INTEGER NOT NULL CHECK(encoding=1),
    record TEXT CHECK(length(CAST(record AS BLOB))<=1048576) NOT NULL
) STRICT;
CREATE INDEX reviewed_definition ON acknowledgements(task_revision);
CREATE TRIGGER launch_evidence_insert AFTER INSERT ON launches
    WHEN NEW.review_required=1 BEGIN
        UPDATE launches SET evidence_version=evidence_version+1 WHERE run_id=NEW.run_id;
    END;
CREATE TRIGGER launch_evidence_update AFTER UPDATE OF start_state,invocation,control_group,
        exit_kind,exit_value,cleanup_confirmed,review_required,log_bytes,stop_reason,output_failed,
        launch_failure,capture_setup_failure,output_evidence,repository_commit,repository_manifest,
        repository_failure,repository_diagnostic,python_environment_version,start_possible ON launches
    WHEN NEW.review_required=1 BEGIN
        UPDATE launches SET evidence_version=evidence_version+1 WHERE run_id=NEW.run_id;
    END;
CREATE TRIGGER run_evidence_update AFTER UPDATE OF phase,result,dispatched_at,completed_at ON runs
    WHEN EXISTS(SELECT 1 FROM launches WHERE run_id=NEW.run_id AND review_required=1) BEGIN
        UPDATE launches SET evidence_version=evidence_version+1 WHERE run_id=NEW.run_id;
    END;
CREATE TRIGGER launch_start_possible BEFORE UPDATE OF start_possible ON launches
    WHEN NEW.start_possible < OLD.start_possible BEGIN
    SELECT RAISE(ABORT,'cannot reset launch evidence');
END;
CREATE TRIGGER launch_supervisor_immutable BEFORE UPDATE OF supervisor ON launches
    WHEN NEW.supervisor IS NOT OLD.supervisor BEGIN
    SELECT RAISE(ABORT,'cannot transfer an execution');
END;
CREATE TABLE schedule_state (
    schedule_id TEXT PRIMARY KEY, active INTEGER NOT NULL CHECK(active IN (0,1)),
    paused INTEGER NOT NULL CHECK(paused IN (0,1)), checkpoint_ms INTEGER NOT NULL, revision BLOB NOT NULL CHECK(length(revision)=32)
) STRICT;
CREATE TABLE schedule_control (id INTEGER PRIMARY KEY CHECK(id=1), paused INTEGER NOT NULL CHECK(paused IN (0,1))) STRICT;
INSERT INTO schedule_control VALUES (1,0);
CREATE TABLE occurrences (
    schedule_id TEXT NOT NULL REFERENCES schedule_state(schedule_id), due_ms INTEGER NOT NULL,
    revision BLOB NOT NULL CHECK(length(revision)=32), decision TEXT NOT NULL CHECK(decision IN ('admitted','paused','admission_closed','schedule_queued','queue_full','too_large')),
    run_id TEXT UNIQUE CHECK((decision='admitted')=(run_id IS NOT NULL)),
    PRIMARY KEY(schedule_id,due_ms)
) STRICT;
CREATE TABLE schedule_gaps (
    id INTEGER PRIMARY KEY, schedule_id TEXT NOT NULL REFERENCES schedule_state(schedule_id),
    after_ms INTEGER, through_ms INTEGER NOT NULL, reason TEXT NOT NULL CHECK(reason IN ('activation','clock_change','first_installation','evaluation_gap')),
    missed_count INTEGER CHECK(missed_count BETWEEN 0 AND 4294967295),
    UNIQUE(schedule_id,after_ms,through_ms,reason)
) STRICT;
CREATE INDEX schedule_gap_history ON schedule_gaps(schedule_id,id);
CREATE TABLE restore_control (
    id INTEGER PRIMARY KEY CHECK(id=1),
    phase TEXT NOT NULL CHECK(phase IN ('backup','review','released'))
) STRICT;
CREATE TABLE restore_reviews (
    generation BLOB NOT NULL CHECK(length(generation)=32), run_id TEXT NOT NULL,
    original_phase TEXT NOT NULL CHECK(original_phase IN ('queued','launching','running','cleaning_up')),
    original_result TEXT CHECK(original_result IN ('success','failure','timeout','cancellation','interruption')),
    decision TEXT, note TEXT, reviewed_at INTEGER, output_bytes INTEGER CHECK(output_bytes>=0),
    CHECK((decision IS NULL AND note IS NULL AND reviewed_at IS NULL) OR
                (decision IS NOT NULL AND note IS NOT NULL AND reviewed_at IS NOT NULL AND
                 length(CAST(note AS BLOB)) BETWEEN 1 AND 4096 AND
                 ((original_phase='queued' AND decision IN ('keep','cancel')) OR
                  (original_phase!='queued' AND decision='interrupt')))),
    PRIMARY KEY(generation, run_id)
) STRICT;
INSERT INTO restore_control VALUES(1,'released');
