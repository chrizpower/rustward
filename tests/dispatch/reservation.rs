use super::*;
use rustward::safety::Safety;

pub(super) struct Native {
    pub safety: Safety,
    pub identity: Option<ExecutionIdentity>,
    pub discarded: Option<String>,
}

#[test]
fn native_start_requires_a_valid_reservation_and_discards_it_on_failure() {
    let mut invalid = identity();
    invalid.invocation = [0; 16];
    for (reserved, expected) in [
        (None, Error::Storage),
        (Some(invalid), Error::Storage),
        (Some(identity()), Error::Closed),
    ] {
        let mut fixture = Fixture::new();
        let (_, id) = fixture.admit();
        let safety = Safety::default();
        let mut session = Session::open_for(
            &fixture.path,
            Limits::default(),
            safety.clone(),
            config::SupervisorKind::Native,
        )
        .unwrap();
        session.set_paused(false).unwrap();
        let permit = claim(&mut session);
        let mut fake = Fake::new(&fixture.path);
        fake.reservation = Some(Native {
            safety,
            identity: reserved,
            discarded: None,
        });
        assert_eq!(
            start(&mut session, permit, &mut fake).unwrap_err(),
            expected
        );
        assert_eq!(fake.calls, 0);
        let discarded = fake.reservation.unwrap().discarded;
        let (possible, reason, review): (bool, Option<String>, bool) = fixture
            .db()
            .query_row(
                "SELECT start_possible,stop_reason,review_required FROM launches WHERE run_id=?1",
                [&id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        if expected == Error::Closed {
            assert_eq!(discarded, Some(id));
            assert!(possible && review);
            assert_eq!(reason.as_deref(), Some("storage"));
        } else {
            assert_eq!(discarded, None);
            assert!(!possible);
            assert_eq!(reason, None);
        }
    }
}
