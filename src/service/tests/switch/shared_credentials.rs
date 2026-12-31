use super::*;

#[test]
fn dispatch_uses_the_admitted_scope_and_current_access_list() {
    for owner in [Native, Systemd] {
        let case = Case::new(owner);
        let fake = Fake::default();
        let mut service = case.service(owner, &fake).unwrap();
        let config = case.root.join("rustward.toml");
        let settings = fs::read_to_string(&config).unwrap();
        let policy = |tasks: &str| {
            fs::write(
                &config,
                format!("{settings}\n[credentials.sample]\ntasks=[{tasks}]\n"),
            )
            .unwrap();
        };
        let private = manual(&mut service, "file").1;
        let shared = |task: &str| {
            let path = case.root.join(format!("tasks/{task}.toml"));
            let text = fs::read_to_string(&path).unwrap();
            fs::write(&path, format!("{text}\ncredential.scope='shared'\n")).unwrap();
        };
        shared("file");
        shared("pipe");
        policy("'file', 'pipe'");
        ok(service.request(Request::Reload));
        let file = manual(&mut service, "file").1;
        let revoked = manual(&mut service, "pipe").1;
        policy("'file'");
        ok(service.request(Request::Reload));
        let unlisted = manual(&mut service, "pipe").1;
        ok(service.request(Request::Resume));
        for (id, directory) in [(&private, "file"), (&file, ".shared")] {
            wait(&mut service, id, "Running");
            let starts = fake.starts();
            let credential = starts.last().unwrap().0.credential_file.as_ref().unwrap();
            assert_eq!(
                credential.source(),
                format!("/etc/rustward/credentials/{directory}/sample.cred")
            );
            fake.finish(id);
            assert_eq!(wait(&mut service, id, "Completed")["result"], "Success");
        }
        for id in [revoked, unlisted] {
            assert_eq!(wait(&mut service, &id, "Completed")["result"], "Failure");
            assert!(!case.root.join("work").join(id).exists());
        }
        fs::write(config, settings).unwrap();
        ok(service.request(Request::Reload));
        let missing = manual(&mut service, "file").1;
        assert_eq!(
            wait(&mut service, &missing, "Completed")["result"],
            "Failure"
        );
        assert_eq!(fake.starts().len(), 2);
    }
}
