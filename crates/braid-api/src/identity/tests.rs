use super::*;
use braid_db::{AccountStatus, PasswordStatus, PasswordThrottle};
use braid_types::Timestamp;
use proptest::prelude::*;

const PASSWORD_ROUTES: [[bool; 4]; 5] = [
    // Password, access token, web session, passkey.
    [true, false, false, false],  // Web password form.
    [false, false, false, false], // Git.
    [false, false, false, false], // LFS.
    [false, false, false, false], // API.
    [false, false, false, false], // Registry.
];

const SIGN_IN_STATES: [[bool; 6]; 3] = [
    [true, true, true, true, true, true],       // Enabled.
    [false, false, false, false, false, false], // Disabled.
    [false, false, false, false, false, false], // Absent.
];

proptest! {
    #[test]
    fn wa_4_password_routes_agree_with_reference(
        order in proptest::array::uniform3(any::<usize>())
    ) {
        let routes = [
            Protocol::WebPassword, Protocol::Git, Protocol::Lfs, Protocol::Api, Protocol::Registry,
        ];
        let credentials = [
            PresentedCredential::Password, PresentedCredential::AccessToken,
            PresentedCredential::WebSession, PresentedCredential::Passkey,
        ];
        let second_factor = [
            SecondFactor::NotEnrolled, SecondFactor::Awaiting, SecondFactor::Verified,
        ];
        // Cover every cell on each run, in generated order.
        for route in 0..routes.len() {
            let route = (route + order[0] % routes.len()) % routes.len();
            for cred in 0..credentials.len() {
                let cred = (cred + order[1] % credentials.len()) % credentials.len();
                for step in 0..second_factor.len() {
                    let step = (step + order[2] % second_factor.len()) % second_factor.len();
                    let accepted = password_entry(routes[route], credentials[cred], second_factor[step]);
                    prop_assert_eq!(accepted, PASSWORD_ROUTES[route][cred]);
                }
            }
        }
    }

    #[test]
    fn ad_6_disabled_is_terminal_for_all_sign_in_methods(
        order in proptest::array::uniform2(any::<usize>())
    ) {
        let statuses = [Some(AccountStatus::Enabled), Some(AccountStatus::Disabled), None];
        let proofs = [
            VerifiedMethod::Password, VerifiedMethod::Totp, VerifiedMethod::Recovery,
            VerifiedMethod::Passkey, VerifiedMethod::Oidc, VerifiedMethod::DeviceApproval,
        ];
        for state in 0..statuses.len() {
            let state = (state + order[0] % statuses.len()) % statuses.len();
            let original = statuses[state];
            for method in 0..proofs.len() {
                let method = (method + order[1] % proofs.len()) % proofs.len();
                let decision = verified_sign_in(statuses[state], proofs[method]);
                prop_assert_eq!(decision != VerifiedSignIn::Denied, SIGN_IN_STATES[state][method]);
                prop_assert_eq!(statuses[state], original);
                if state == 0 {
                    prop_assert_eq!(decision == VerifiedSignIn::Pending, method == 0);
                }
            }
        }
    }

    #[test]
    fn wa_7_rejects_non_scalar_duplicate_unknown_and_nested_fields(
        value in ".{0,60}",
        key in "[a-z]{1,12}",
        number in any::<i64>(),
    ) {
        let quoted = serde_json::to_string(&value).unwrap();
        let bad_values = [format!("[{quoted}]"), format!("{{\"nested\":{quoted}}}"),
            number.to_string(), "true".into(), "null".into()];
        for field in ["login", "password"] {
            let other = if field == "login" { "password" } else { "login" };
            for bad in &bad_values {
                let body = format!(r#"{{"{other}":"valid","{field}":{bad}}}"#);
                prop_assert!(PasswordSignInBody::parse_json(body.as_bytes()).is_err());
            }
            let body = format!(r#"{{"{other}":"valid","{field}":"valid","{field}":{quoted}}}"#);
            prop_assert!(PasswordSignInBody::parse_json(body.as_bytes()).is_err());
        }
        let extra = format!(r#"{{"login":"valid","password":"valid","{key}":{quoted}}}"#);
        prop_assert!(PasswordSignInBody::parse_json(extra.as_bytes()).is_err());
        let positional = format!(r#"["valid",{quoted}]"#);
        prop_assert!(PasswordSignInBody::parse_json(positional.as_bytes()).is_err());
    }
}

#[test]
fn wa_7_decode_preserves_password_and_normalizes_only_login() {
    let body = PasswordSignInBody::parse_json(
        br#"{"password":" secret \t\n","login":"  A@Example.COM "}"#,
    )
    .unwrap();
    assert_eq!(body.login.as_str(), "a@example.com");
    assert_eq!(body.password.as_bytes(), b" secret \t\n");
    for bad in [
        r#"{"password":"secret","login":"alias","\u006cogin":"other"}"#,
        r#"{"password":"secret"}"#,
        r#"{"login":"alias"}"#,
        r#"{"login":" ","password":"secret"}"#,
        r#"{"login":"alias","password":""}"#,
        r#"{"login":"alias","password":"secret"} {}"#,
    ] {
        assert!(PasswordSignInBody::parse_json(bad.as_bytes()).is_err());
    }
    for (login, password) in [
        ("a".repeat(255), "b".into()),
        ("a".into(), "b".repeat(1025)),
    ] {
        let bad = serde_json::json!({"login": login, "password": password});
        assert!(PasswordSignInBody::parse_json(&serde_json::to_vec(&bad).unwrap()).is_err());
    }
}

#[test]
fn d47_pair_five_failures_then_fifteen_minutes() {
    let start = Timestamp::from_unix_micros(10_000_000);
    let until = Timestamp::from_unix_micros(910_000_000);
    let mut pair = PasswordThrottle::default();
    for remaining in (1..=4).rev() {
        pair = pair.after_failure(start).unwrap();
        assert_eq!(pair.status(start), PasswordStatus::Ready { remaining });
    }
    pair = pair.after_failure(start).unwrap();
    assert_eq!(pair.status(start), PasswordStatus::Paused { until });
    assert!(pair.after_failure(start).is_err());
    assert_eq!(
        pair.status(Timestamp::from_unix_micros(909_999_999)),
        PasswordStatus::Paused { until }
    );
    assert_eq!(pair.status(until), PasswordStatus::Ready { remaining: 5 });
}
