use super::Account;
use crate::{Process, Violation};
use braid_api::credentials::{
    CredentialKind, CredentialSubject, MintedCredential, authenticate_web_session, mint,
    present_pending_password,
};
use braid_db::{
    AccountStatus, Db, DbError, InstanceRole, IssuedCredential, LoginKey, Mutation,
    NewPendingPassword, NewUser, NewWebSession, PageLimit, PasswordAttempt, PasswordCompletion,
    PasswordFactor, PasswordHash, PasswordProof, PasswordStart, PendingPasswordHash, Request,
    SetupTokenHash, SignInAttempt, SignInOutcome, SubscriberId, User, WebSession, WebSessionClient,
    WebSessionHash,
};
use braid_outbox::Wake;
use braid_rt::Clock;
use braid_types::{Actor, PendingPasswordId, RequestId, Timestamp, UserId, WebSessionId};
use std::net::Ipv4Addr;

impl Account {
    pub(super) fn id(self) -> UserId {
        UserId::from_timestamp(Timestamp::from_unix_micros(0), [self.number(); 10]).unwrap()
    }

    pub(super) fn other(self) -> Self {
        match self {
            Self::Admin => Self::Member,
            Self::Member => Self::Admin,
        }
    }

    pub(super) fn matches(self, user: &User) -> bool {
        let role = match self {
            Self::Admin => InstanceRole::Admin,
            Self::Member => InstanceRole::Member,
        };
        user.id == self.id()
            && user.role == role
            && user.status == AccountStatus::Enabled
            && user.username.as_str() == self.login()
            && user.email.as_ref().map(LoginKey::as_str) == Some(self.email())
    }

    fn number(self) -> u8 {
        match self {
            Self::Admin => 1,
            Self::Member => 2,
        }
    }

    fn login(self) -> &'static str {
        match self {
            Self::Admin => "dst-indigoadmin",
            Self::Member => "dst-saffronmember",
        }
    }

    fn email(self) -> &'static str {
        match self {
            Self::Admin => "admin-private@indigo.example",
            Self::Member => "member-private@saffron.example",
        }
    }

    fn user(self) -> NewUser {
        NewUser {
            id: self.id(),
            username: LoginKey::new(self.login()).unwrap(),
            email: LoginKey::new(self.email()),
            password: PasswordHash::from_phc("simulator fixture, not a password".into()),
        }
    }
}

pub(super) struct Cookie {
    pub(super) id: WebSessionId,
    pub(super) secret: MintedCredential,
}

impl Cookie {
    fn mint(process: &Process, account: Account) -> Result<Self, Violation> {
        let now = process.runtime.now();
        let id = WebSessionId::from_timestamp(now, [account.number(); 10]).unwrap();
        let expires_at = WebSession::expiry_for_grant(now).map_err(fixture_error)?;
        let secret = mint(
            CredentialKind::WebSession,
            CredentialSubject::Account(account.id()),
            Some(expires_at),
            &process.runtime,
        )
        .map_err(|err| Violation::new("shell-fixture", err.to_string()))?;
        Ok(Self { id, secret })
    }

    fn grant(&self) -> NewWebSession {
        let stored = self.secret.stored();
        NewWebSession {
            id: self.id,
            hash: WebSessionHash::from_bytes(*stored.digest().as_bytes()),
            display_hint: stored.metadata().display_hint,
            client: WebSessionClient::new("Simulated browser", "192.0.2.10".parse().unwrap()),
        }
    }
}

pub(super) struct Credentials {
    admin: Cookie,
    member: Cookie,
}

impl Credentials {
    pub(super) fn cookie(&self, account: Account) -> &Cookie {
        match account {
            Account::Admin => &self.admin,
            Account::Member => &self.member,
        }
    }
}

pub(super) async fn provision(process: &Process) -> Result<Credentials, Violation> {
    use Account::{Admin, Member};

    let db = &process.db;
    let now = process.runtime.now();
    let setup = mint(
        CredentialKind::SetupToken,
        CredentialSubject::Instance,
        None,
        &process.runtime,
    )
    .map_err(|err| Violation::new("shell-fixture", err.to_string()))?;
    let stored = setup.stored();
    let setup_hash = || SetupTokenHash::from_bytes(*stored.digest().as_bytes());
    db.rotate_setup_token(
        request(1),
        IssuedCredential {
            hash: setup_hash(),
            display_hint: stored.metadata().display_hint,
        },
    )
    .await
    .map_err(fixture_error)?;
    let admin = Cookie::mint(process, Admin)?;
    db.create_first_admin(request(2), setup_hash(), Admin.user(), admin.grant())
        .await
        .map_err(fixture_error)?;
    let member_user = db
        .create_user(
            Mutation {
                actor: Actor::User { user: Admin.id() },
                request: request(3),
            },
            Member.user(),
        )
        .await
        .map_err(fixture_error)?
        .value;

    // Supply prepared first-factor evidence for fixture setup. Even the
    // fixture needs a committed continuation before it can get a session.
    let member = Cookie::mint(process, Member)?;
    let expires_at =
        Timestamp::from_unix_micros(now.as_unix_micros().checked_add(1_000_000).unwrap());
    let source = Ipv4Addr::LOCALHOST.into();
    let proof = PasswordProof {
        user: member_user.id,
        auth_version: member_user.auth_version,
        attempt: PasswordAttempt::new(member_user.username, source),
        expires_at,
    };
    let minted = mint(
        CredentialKind::PendingPassword,
        CredentialSubject::Account(member_user.id),
        Some(expires_at),
        &process.runtime,
    )
    .map_err(|err| Violation::new("shell-fixture", err.to_string()))?;
    let selector = PendingPasswordId::from_timestamp(now, [Member.number(); 10]).unwrap();
    let stored = minted.stored();
    let started = db
        .begin_password_sign_in(
            request(4),
            proof,
            NewPendingPassword {
                id: selector,
                issued: IssuedCredential {
                    hash: PendingPasswordHash::from_bytes(*stored.digest().as_bytes()),
                    display_hint: stored.metadata().display_hint,
                },
            },
        )
        .await
        .map_err(fixture_error)?;
    if started.value != PasswordStart::Pending {
        return Err(Violation::new(
            "shell-fixture",
            "member continuation was not issued",
        ));
    }
    let pending = present_pending_password(selector, minted.bearer(), source)
        .ok_or_else(|| Violation::new("shell-fixture", "invalid minted continuation"))?;
    let result = db
        .complete_password_sign_in(
            request(5),
            SignInAttempt::Prepared {
                proof: PasswordCompletion {
                    pending,
                    factor: PasswordFactor::PasswordOnly,
                },
                session: member.grant(),
            },
        )
        .await
        .map_err(fixture_error)?;
    if !matches!(result.value, SignInOutcome::Granted(session) if session.id == member.id) {
        return Err(Violation::new(
            "shell-fixture",
            "member session grant failed",
        ));
    }

    let credentials = Credentials { admin, member };
    for account in [Admin, Member] {
        let cookie = credentials.cookie(account);
        let user = authenticate_web_session(db, cookie.id, cookie.secret.bearer())
            .await
            .map_err(fixture_error)?
            .filter(|user| account.matches(user))
            .ok_or_else(|| {
                Violation::new("shell-fixture-authentication", format!("{account:?}"))
            })?;
        process.private_canary(account.id(), "account id", user.id.to_string().as_bytes());
        process.private_canary(account.id(), "session id", cookie.id.to_string().as_bytes());
        process.private_canary(
            account.id(),
            "account login",
            user.username.as_str().as_bytes(),
        );
        if let Some(email) = user.email {
            process.private_canary(account.id(), "account email", email.as_str().as_bytes());
        }
    }

    Wake::default()
        .subscribe(
            SubscriberId::new("sim-shell").unwrap(),
            PageLimit::new(PageLimit::MAX).unwrap(),
        )
        .deliver_batch(db, |event| {
            process.send_event(event);
            std::future::ready(Ok::<_, std::convert::Infallible>(()))
        })
        .await
        .map_err(|err| Violation::new("shell-fixture-outbox", err.to_string()))?;
    Ok(credentials)
}

fn request(sample: u8) -> Request {
    Request {
        id: RequestId::from_timestamp(Timestamp::from_unix_micros(0), [sample; 10]).unwrap(),
    }
}

fn fixture_error(error: DbError) -> Violation {
    Violation::new("shell-fixture", error.to_string())
}
