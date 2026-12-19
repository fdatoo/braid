//! Schema 1 row relationships and domains implied by its CHECK expressions.
//! Unrestricted columns are generated from the fixture's SQLite metadata.

use super::*;

// Parent rows are written before their foreign-key dependents.
const TABLES: &[&str] = &[
    "users",
    "login_keys",
    "credentials",
    "recovery_codes",
    "passkeys",
    "spent_passkey_challenges",
    "password_throttles",
    "pending_password_sign_ins",
    "web_sessions",
    "invites",
    "settings_instance",
    "feature_flags",
    "outbox",
    "audit",
    "outbox_retention",
    "outbox_subscribers",
];

#[derive(Clone, Debug)]
pub(super) struct Sample {
    bytes: [u8; 32],
    text: String,
    number: i64,
}

fn sample() -> impl Strategy<Value = Sample> {
    let text = prop_oneof![
        Just(String::new()),
        Just("'\0雪".into()),
        prop::collection::vec(any::<char>(), 0..16).prop_map(|chars| chars.into_iter().collect()),
    ];
    let integer = prop_oneof![Just(i64::MIN), Just(i64::MAX), any::<i64>()];
    (any::<[u8; 32]>(), text, integer).prop_map(|(bytes, text, number)| Sample {
        bytes,
        text,
        number,
    })
}

#[derive(Debug)]
pub(super) struct Case {
    setup_token: bool,
    configured: bool,
    sparse: Sample,
    populated: Sample,
}

pub(super) fn cases() -> impl Strategy<Value = Case> {
    (any::<bool>(), any::<bool>(), sample(), sample()).prop_map(
        |(setup_token, configured, sparse, populated)| Case {
            setup_token,
            configured,
            sparse,
            populated,
        },
    )
}

pub(super) fn populate(tx: &Transaction<'_>, case: &Case) -> Result<(), DbError> {
    let mut covered: Vec<_> = TABLES.iter().map(|name| format!("main.{name}")).collect();
    covered.sort();
    if user_tables(tx).map_err(storage)? != covered {
        return Err(problem(
            "schema 1 fixture tables do not match the row generator",
        ));
    }
    for table in TABLES {
        let singleton = matches!(*table, "settings_instance" | "outbox_retention");
        if singleton {
            write_row(tx, "main", table, singleton, |column| {
                let filled = if column.name.starts_with("setup_") {
                    case.setup_token
                } else {
                    case.configured
                };
                let sample = if filled {
                    &case.populated
                } else {
                    &case.sparse
                };
                sample.value(table, column, filled)
            })?;
        } else {
            // Every case has both sides of the old nullable relationships.
            for (filled, sample) in [(false, &case.sparse), (true, &case.populated)] {
                write_row(tx, "main", table, singleton, |column| {
                    sample.value(table, column, filled)
                })?;
            }
        }
    }
    Ok(())
}

impl Sample {
    fn value(&self, table: &str, column: &Column, filled: bool) -> Value {
        let slot = u8::from(filled);
        let n = self.number;
        let blob = |len, purpose| {
            let mut bytes = self.bytes[..len].to_vec();
            bytes[0] = slot;
            bytes[1] = purpose;
            Value::Blob(bytes)
        };
        let name = column.name.as_str();
        match (table, name) {
            ("users", "id") => blob(16, 0),
            ("passkeys", "user_id") if !filled => Value::Null,
            ("passkeys", "id") => blob(2 + usize::from(self.bytes[0] % 31), 8),
            (_, "user_id") => blob(16, 0),
            ("spent_passkey_challenges", "id") => blob(32, 1),
            ("recovery_codes" | "pending_password_sign_ins" | "web_sessions", "id") => blob(16, 1),
            ("invites", "selector") => blob(16, 1),
            ("audit", "request_id") => blob(16, 1),
            ("recovery_codes" | "invites", "retired_at") => optional(!filled, Value::Integer(n)),
            (_, "digest") => optional(filled || !column.nullable, blob(32, 2)),
            (_, "display_hint") => blob(4, 3),
            (_, "source") => blob(16, 4),
            ("credentials", "totp_step") => optional(filled, blob(8, 5)),
            ("settings_instance", "setup_digest") => optional(filled, blob(32, 6)),
            ("settings_instance", "setup_display_hint") => optional(filled, blob(4, 7)),
            ("settings_instance" | "outbox_retention", "id") => Value::Integer(1),
            ("settings_instance", "ssh_port") => {
                optional(filled, Value::Integer(1 + n.rem_euclid(65535)))
            }
            ("pending_password_sign_ins", "auth_version") => {
                Value::Integer(n.max(1).saturating_add(1))
            }
            (_, "version" | "auth_version") => {
                optional(filled || !column.nullable, Value::Integer(n.max(1)))
            }
            ("users", "disabled") => Value::Integer((n >> 1) & 1),
            (_, "admin" | "enabled" | "denied") => Value::Integer(n & 1),
            ("password_throttles", "remaining") => {
                optional(filled, Value::Integer(1 + n.rem_euclid(5)))
            }
            ("password_throttles", "paused_until") => optional(!filled, Value::Integer(n)),
            ("web_sessions", "created_at") => Value::Integer(n.min(i64::MAX - 1)),
            ("web_sessions", "expires_at") => Value::Integer(n.saturating_add(1)),
            ("outbox_retention", "pruned_through") => Value::Integer(n.max(0)),
            (_, "seq") => Value::Integer(1 + i64::from(slot)),
            // Old SQLite admits blanks and opaque bytes, even where current
            // domain constructors or serializers could not produce them.
            ("users", "username") if !filled => Value::Text(String::new()),
            _ if !filled && column.nullable => Value::Null,
            _ => match column.kind.as_str() {
                "INTEGER" => Value::Integer(n),
                "TEXT" => Value::Text(format!("{slot}:{}:{name}", self.text)),
                "BLOB" => Value::Blob(self.bytes[..usize::from(self.bytes[31] % 33)].to_vec()),
                kind => panic!("unsupported schema 1 column {table}.{name} ({kind})"),
            },
        }
    }
}

fn optional(present: bool, value: Value) -> Value {
    if present { value } else { Value::Null }
}

#[test]
fn up_2_required_email_backfill_detects_old_nulls_and_preserves_existing_values() {
    fn backfill(tx: &Transaction<'_>, email: &str) -> Result<(), DbError> {
        tx.execute_batch(&format!(
            "CREATE TABLE main.user_email (
                user_id BLOB PRIMARY KEY REFERENCES users(id),
                email TEXT NOT NULL
             ) STRICT, WITHOUT ROWID;
             INSERT INTO main.user_email SELECT id, {email} FROM main.users;"
        ))
        .map_err(storage)
    }

    fn expected_email(before: &mut Payload) {
        let users = &before["main.users"];
        let column = |name| users.columns.iter().position(|c| c == name).unwrap();
        let (id, email) = (column("id"), column("email"));
        let rows = users
            .rows
            .iter()
            .map(|row| {
                let email = match &row[email] {
                    Value::Null => Value::Text("unknown".into()),
                    text => text.clone(),
                };
                vec![row[id].clone(), email]
            })
            .collect();
        before.insert(
            "main.user_email".into(),
            Table {
                columns: vec!["user_id".into(), "email".into()],
                rows,
            },
        );
    }

    static GOOD: &[Migration] = &[
        REGISTRY[0],
        Migration {
            version: 2,
            name: "preserve old emails",
            apply: |tx| backfill(tx, "coalesce(email, 'unknown')"),
        },
    ];
    static NO_BACKFILL: &[Migration] = &[
        REGISTRY[0],
        Migration {
            version: 2,
            name: "forget old nulls",
            apply: |tx| backfill(tx, "email"),
        },
    ];
    static LOSES_DATA: &[Migration] = &[
        REGISTRY[0],
        Migration {
            version: 2,
            name: "overwrite old emails",
            apply: |tx| backfill(tx, "'unknown'"),
        },
    ];
    static HOOKS: &[Expectation] = &[expected_email];

    let (executor, rt, _) = fixture();
    let files = read_fixture(1);
    executor.block_on(async {
        for (registry, failure) in [
            (GOOD, None),
            (
                NO_BACKFILL,
                Some("NOT NULL constraint failed: user_email.email"),
            ),
            (LOSES_DATA, Some("main.user_email changed unexpectedly")),
        ] {
            let data = tempfile::tempdir().unwrap();
            copy_fixture(&rt, data.path(), &files).await.unwrap();
            let sample = Sample {
                bytes: [0; 32],
                text: "old email".into(),
                number: 0,
            };
            {
                let mut db = open_files(&data.path().join("db")).unwrap();
                let tx = db.transaction().unwrap();
                populate(
                    &tx,
                    &Case {
                        setup_token: false,
                        configured: false,
                        sparse: sample.clone(),
                        populated: sample,
                    },
                )
                .unwrap();
                tx.commit().unwrap();
            }
            let result = verify_upgrade(&rt, data.path(), 1, registry, HOOKS).await;
            if let Some(failure) = failure {
                let error = causes(&result.unwrap_err());
                assert!(error.contains(failure), "{error}");
            } else {
                result.unwrap_or_else(|error| panic!("{}", causes(&error)));
            }
        }
    });
}
