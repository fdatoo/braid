//! Shared storage, identity and API contracts.

use braid_types::{
    Actor, AgentId, ApiError, BraidComponent, DeployKeyId, ErrorCode, HashAlgorithm, JobId, Oid,
    PushRule, RepoId, RequestId, SessionGrants, SessionId, Timestamp, TokenId, TokenScope,
    TokenScopes, TrustTier, UserId,
};
use serde_json::{from_value, json, to_value};

#[test]
fn uuid_v7_matches_wire_and_storage_fixture() {
    // RFC 9562 Appendix A.6.
    let bytes = [
        0x01, 0x7f, 0x22, 0xe2, 0x79, 0xb0, 0x7c, 0xc3, 0x98, 0xc4, 0xdc, 0x0c, 0x0c, 0x07, 0x39,
        0x8f,
    ];
    let entropy = [0x0c, 0xc3, 0x18, 0xc4, 0xdc, 0x0c, 0x0c, 0x07, 0x39, 0x8f];
    let timestamp = Timestamp::from_unix_micros(1_645_557_742_000_000);
    let text = "017f22e2-79b0-7cc3-98c4-dc0c0c07398f";
    let id = RepoId::from_timestamp(timestamp, entropy).unwrap();

    assert_eq!(id.as_bytes(), &bytes);
    assert_eq!(RepoId::from_bytes(bytes).unwrap(), id);
    assert_eq!(text.parse::<RepoId>().unwrap(), id);
    assert_eq!(to_value(id).unwrap(), json!(text));
    assert_eq!(from_value::<RepoId>(json!(text)).unwrap(), id);
    assert_eq!(size_of::<RepoId>(), 16);
}

#[test]
fn uuid_v7_rejects_bad_version_variant_and_timestamp() {
    for text in [
        "00000000-0000-0000-0000-000000000000",
        "017f22e2-79b0-4cc3-98c4-dc0c0c07398f",
        "017f22e2-79b0-7cc3-18c4-dc0c0c07398f",
    ] {
        assert!(text.parse::<UserId>().is_err());
        assert!(from_value::<UserId>(json!(text)).is_err());
    }
    let mut wrong_variant = [0; 16];
    wrong_variant[6] = 0x70;
    assert!(UserId::from_bytes(wrong_variant).is_err());

    let first_ms_not_representable = (1_i64 << 48) * 1_000;
    for invalid in [-1, first_ms_not_representable] {
        assert!(UserId::from_timestamp(Timestamp::from_unix_micros(invalid), [0; 10]).is_err());
    }
    let last = UserId::from_timestamp(
        Timestamp::from_unix_micros(first_ms_not_representable - 1),
        [0; 10],
    )
    .unwrap();
    assert_eq!(&last.as_bytes()[..6], &[0xff; 6]);
}

#[test]
fn timestamps_preserve_signed_integer_microseconds() {
    for micros in [i64::MIN, -1, 0, 1_234_567, i64::MAX] {
        let timestamp = Timestamp::from_unix_micros(micros);
        assert_eq!(timestamp.as_unix_micros(), micros);
        assert_eq!(to_value(timestamp).unwrap(), json!(micros));
        assert_eq!(from_value::<Timestamp>(json!(micros)).unwrap(), timestamp);
    }
    assert!(from_value::<Timestamp>(json!(1.5)).is_err());
}

#[test]
fn oid_is_full_width_and_round_trips_blob_and_hex() {
    let text = "0123456789abcdef0123456789abcdef01234567";
    let bytes = [
        0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd,
        0xef, 0x01, 0x23, 0x45, 0x67,
    ];
    let oid = Oid::from_bytes(HashAlgorithm::Sha1, &bytes).unwrap();
    assert_eq!(oid.as_bytes(), bytes);
    assert_eq!(oid.algorithm(), HashAlgorithm::Sha1);
    assert_eq!(text.to_uppercase().parse::<Oid>().unwrap(), oid);
    assert_eq!(oid.to_string(), text);
    assert_eq!(to_value(oid).unwrap(), json!(text));
    assert_eq!(from_value::<Oid>(json!(text)).unwrap(), oid);
    for invalid in ["0123456", &"0".repeat(64), &"g".repeat(40), &"é".repeat(20)] {
        assert!(invalid.parse::<Oid>().is_err());
        assert!(from_value::<Oid>(json!(invalid)).is_err());
    }
    assert!(Oid::from_bytes(HashAlgorithm::Sha1, &[0; 19]).is_err());
    assert!(Oid::from_bytes(HashAlgorithm::Sha1, &[0; 32]).is_err());
}

#[test]
fn error_envelope_stabilizes_code_and_request_id() {
    let error = ApiError {
        code: ErrorCode::NotFound,
        message: "Resource not found".into(),
        request_id: "017f22e2-79b0-7cc3-98c4-dc0c0c07398f"
            .parse::<RequestId>()
            .unwrap(),
    };
    let wire = json!({
        "code": "not_found",
        "message": "Resource not found",
        "request_id": "017f22e2-79b0-7cc3-98c4-dc0c0c07398f"
    });
    assert_eq!(to_value(&error).unwrap(), wire);
    assert_eq!(from_value::<ApiError>(wire).unwrap(), error);
}

#[test]
fn ci_10_only_actors_with_a_user_principal_supply_one() {
    let id = "017f22e2-79b0-7cc3-98c4-dc0c0c07398f";
    let user = id.parse::<UserId>().unwrap();
    let repo = id.parse::<RepoId>().unwrap();
    let session = id.parse::<SessionId>().unwrap();
    let agent = id.parse::<AgentId>().unwrap();

    assert_eq!(Actor::User { user }.principal_user(), Some(user));
    let token = Actor::Token {
        user,
        token: id.parse::<TokenId>().unwrap(),
        scopes: TokenScopes {
            scopes: [TokenScope::RepoRead].into(),
            repositories: Some([repo].into()),
        },
    };
    assert_eq!(token.principal_user(), Some(user));
    let work = Actor::Session {
        session,
        agent,
        principal: user,
        grants: SessionGrants {
            repo,
            branch_scope: Some("work/*".into()),
            push: PushRule::Ask,
        },
    };
    assert_eq!(work.principal_user(), Some(user));

    for actor in [
        Actor::Braid {
            component: BraidComponent::Queue,
        },
        Actor::Anonymous,
        Actor::Reviewer {
            session,
            agent,
            repo,
        },
        Actor::DeployKey {
            key: id.parse::<DeployKeyId>().unwrap(),
            repo,
            write: false,
        },
        Actor::Job {
            job: id.parse::<JobId>().unwrap(),
            trust_tier: TrustTier::Untrusted,
            repo,
            permissions: Default::default(),
        },
    ] {
        assert_eq!(actor.principal_user(), None, "{actor:?}");
    }
}
