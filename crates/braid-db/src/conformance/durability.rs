//! Bounded generated write groups shared by differential and crash tests.

use super::*;
use std::net::{IpAddr, Ipv6Addr};

/// One domain write in a generated durability group.
#[derive(Debug, Clone, Copy)]
pub enum Write {
    /// Publish the first setup token.
    RotateSetup,
    /// Consume the setup token, install the admin and grant their first session.
    Claim,
    /// Issue a member invite.
    Invite(u8),
    /// Consume an invite and create the member, login keys and credentials.
    Redeem(u8),
    /// Persist a password continuation for a new member.
    Begin(u8),
    /// Grant a web session for the new member.
    Grant(u8),
    /// Disable a member and revoke their live sessions.
    Disable(u8),
    /// Mark the group in domain state.
    Flag(u8, bool),
}

/// Wall time for writes and reads in the reference workload.
pub fn timestamp() -> Timestamp {
    time(NOW)
}

/// Generates five groups. An invite is issued in the group before redemption,
/// so dropping a group must leave its invite usable, not merely its user absent.
pub fn groups(seed: u64) -> Vec<Vec<Write>> {
    let mut random = Seed(seed);
    let mut groups = vec![vec![Write::RotateSetup, Write::Claim, Write::Invite(2)]];
    for user in 2..=5 {
        let mut writes = vec![Write::Redeem(user), Write::Begin(user)];
        if user != 2 {
            writes.push(Write::Grant(user));
        }
        if user < 5 {
            writes.insert(random.pick(writes.len() + 1), Write::Invite(user + 1));
        }
        if user > 2 && (user == 3 || random.pick(2) == 0) {
            writes.insert(random.pick(writes.len() + 1), Write::Disable(user - 1));
        }
        // Leave one live continuation across a commit boundary. Complete it
        // before the next group can disable the account.
        if user == 3 {
            writes.insert(0, Write::Grant(2));
        }
        groups.push(writes);
    }
    for (group, writes) in groups.iter_mut().enumerate() {
        writes.push(Write::Flag(group as u8, random.pick(2) == 0));
    }
    groups
}

/// The state marker unique to a generated group.
pub fn flag_name(group: u8) -> String {
    format!("durability-group-{group}")
}

fn slot(user: u8, offset: u64) -> u64 {
    2_000 + u64::from(user) * 100 + offset
}

fn source(user: u8) -> IpAddr {
    if user.is_multiple_of(2) {
        Ipv4Addr::new(198, 51, 100, user).into()
    } else {
        Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, u16::from(user)).into()
    }
}

fn presentation(user: u8) -> PendingPasswordPresentation {
    PendingPasswordPresentation {
        source: source(user),
        ..pending_presentation(slot(user, 5), user)
    }
}

impl Write {
    /// Submits exactly one write through the database port and returns its
    /// acknowledged outbox position.
    pub async fn run(self, db: &impl Db) -> Result<OutboxSeq, DbError> {
        let selector = |user| InviteSelector([user; 16]);
        Ok(match self {
            Self::RotateSetup => {
                db.rotate_setup_token(request(1), setup_issued(1))
                    .await?
                    .seq
            }
            Self::Claim => {
                let session = session(1);
                let hint = session.display_hint;
                let client = session.client.clone();
                let claim = db
                    .create_first_admin(request(2), setup_token(1), new_user(1), session)
                    .await?;
                assert_eq!(claim.value.display_hint, hint);
                assert_eq!(claim.value.client, Some(client));
                assert_eq!(claim.value.last_used_at, Some(timestamp()));
                claim.seq
            }
            Self::Invite(user) => {
                db.issue_invite(
                    admin_mutation(slot(user, 0)),
                    selector(user),
                    invite_issued(user),
                    time(NOW + 30),
                )
                .await?
                .seq
            }
            Self::Redeem(user) => {
                db.redeem_invite(
                    request(slot(user, 1)),
                    selector(user),
                    invite_token(user),
                    new_user(user.into()),
                )
                .await?
                .seq
            }
            Self::Begin(user) => {
                let mut password = proof(user.into(), 1, user, NOW + 30);
                password.attempt = PasswordAttempt::new(login(user.into()), source(user));
                let started = start_password(db, slot(user, 5), password).await?;
                assert_eq!(started.value, PasswordStart::Pending);
                started.seq
            }
            Self::Grant(user) => {
                let mut session = session(user.into());
                let hint = session.display_hint;
                let device = format!("Member {user} browser");
                session.client = WebSessionClient::new(&device, session.client.ip_address());
                let grant = complete_password(
                    db,
                    request(slot(user, 2)),
                    presentation(user),
                    PasswordFactor::PasswordOnly,
                    session,
                )
                .await?;
                let SignInOutcome::Granted(session) = grant.value else {
                    panic!(
                        "expected a session grant for member {user}, got {:?}",
                        grant.value
                    );
                };
                assert_eq!(session.display_hint, hint);
                assert_eq!(
                    session.client,
                    Some(WebSessionClient::new(&device, source(user)))
                );
                assert_eq!(session.last_used_at, Some(timestamp()));
                grant.seq
            }
            Self::Disable(user) => {
                db.disable_user(admin_mutation(slot(user, 3)), user_id(user.into()))
                    .await?
                    .seq
            }
            Self::Flag(group, value) => {
                db.set_feature_flag(
                    mutation(slot(group, 4)),
                    fixture_flag(flag_name(group)),
                    None,
                    value,
                )
                .await?
                .seq
            }
        })
    }
}

/// Compares the visible state and committed effects of the generated groups.
/// Both adapters must use the workload's clock.
pub async fn assert_state(actual: &impl Db, model: &impl Db) {
    assert_eq!(
        actual.is_claimed().await.unwrap(),
        model.is_claimed().await.unwrap()
    );
    assert_eq!(
        actual.setup_token_metadata().await.unwrap(),
        model.setup_token_metadata().await.unwrap()
    );
    assert_eq!(
        actual.list_invites(page(None, 10)).await.unwrap(),
        model.list_invites(page(None, 10)).await.unwrap()
    );
    for group in 0..5 {
        let name = flag_name(group);
        assert_eq!(
            actual.feature_flag(fixture_flag(&name)).await.unwrap(),
            model.feature_flag(fixture_flag(&name)).await.unwrap()
        );
    }
    for id in 1..=5 {
        let view = |login: Option<Login>| {
            login.map(|login| (login.user, login.password.as_phc().to_owned()))
        };
        for key in [login(id), alias(id)] {
            assert_eq!(
                view(actual.lookup_login(&key).await.unwrap()),
                view(model.lookup_login(&key).await.unwrap()),
                "login {key:?}"
            );
        }
        assert_eq!(
            actual
                .lookup_web_session(session_id(id), &session_hash(id))
                .await
                .unwrap(),
            model
                .lookup_web_session(session_id(id), &session_hash(id))
                .await
                .unwrap(),
            "session {id}"
        );
        let pending = presentation(id as u8);
        let context =
            |proof: PendingPasswordContext| (proof.user, proof.auth_version, proof.totp.is_some());
        assert_eq!(
            actual
                .lookup_pending_password(&pending)
                .await
                .unwrap()
                .map(context),
            model
                .lookup_pending_password(&pending)
                .await
                .unwrap()
                .map(context),
            "pending credential for user {id}"
        );
        match (
            actual
                .list_pending_passwords(user_id(id), page(None, 10))
                .await,
            model
                .list_pending_passwords(user_id(id), page(None, 10))
                .await,
        ) {
            (Ok(actual), Ok(model)) => assert_eq!(actual, model, "continuations for user {id}"),
            (Err(DbError::NotFound), Err(DbError::NotFound)) => {}
            (actual, model) => panic!("continuations for user {id}: {actual:?} vs {model:?}"),
        }
        match (
            actual.list_web_sessions(user_id(id), page(None, 10)).await,
            model.list_web_sessions(user_id(id), page(None, 10)).await,
        ) {
            (Ok(actual), Ok(model)) => assert_eq!(actual, model, "sessions for user {id}"),
            (Err(DbError::NotFound), Err(DbError::NotFound)) => {}
            (actual, model) => panic!("sessions for user {id}: {actual:?} vs {model:?}"),
        }
    }
    assert_effects(actual, model).await;
}

async fn assert_effects(actual: &impl Db, model: &impl Db) {
    let outbox = outbox_since(actual, None).await;
    assert_eq!(outbox, outbox_since(model, None).await);
    assert_eq!(
        audit_since(actual, None).await,
        audit_since(model, None).await
    );
    for (offset, event) in outbox.iter().enumerate() {
        assert_eq!(event.seq, seq(offset as i64 + 1));
    }
    assert!(matches!(
        actual
            .read_outbox(page(Some(seq(outbox.len() as i64 + 1)), 1))
            .await,
        Err(DbError::InvalidCursor)
    ));
}

/// Probes every invite after checking the recovered prefix. The probe may
/// consume an invite if its issuance survived but its redemption did not.
pub async fn assert_invites(actual: &impl Db, model: &impl Db) {
    async fn redeem(db: &impl Db, user: u8) -> Result<Committed<User>, DbError> {
        db.redeem_invite(
            request(3_000 + u64::from(user)),
            InviteSelector([user; 16]),
            invite_token(user),
            new_user(50 + u64::from(user)),
        )
        .await
    }

    for user in 2..=5 {
        match (redeem(actual, user).await, redeem(model, user).await) {
            (Ok(actual), Ok(model)) => assert_eq!(actual, model, "invite {user}"),
            (Err(DbError::AuthenticationRejected), Err(DbError::AuthenticationRejected)) => {}
            (actual, model) => panic!("invite {user}: {actual:?} vs {model:?}"),
        }
    }
    assert_effects(actual, model).await;
}
