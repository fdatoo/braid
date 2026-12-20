//! Schema 3 stores old opaque rows separately from usable credentials.

use super::*;

pub(super) fn populate(
    tx: &Transaction<'_>,
    (historical, activity, device): &(v1::Case, bool, &str),
    (reused, last_used, number, bytes): (bool, bool, i64, [u8; 32]),
) -> Result<(), DbError> {
    v1::populate_with_session_columns(
        tx,
        historical,
        "legacy_passkeys",
        v2::session_columns(*activity, device),
    )?;
    if last_used {
        tx.execute("INSERT INTO passkey_replay_floor VALUES (1, ?1)", [number])
            .map_err(storage)?;
    }
    let owner: Vec<u8> = tx
        .query_row("SELECT min(id) FROM users", [], |row| row.get(0))
        .map_err(storage)?;
    let old_id: Vec<u8> = tx
        .query_row("SELECT min(id) FROM legacy_passkeys", [], |row| row.get(0))
        .map_err(storage)?;
    let new_id = |suffix| [bytes.as_slice(), &[suffix]].concat();
    // Generate a legacy fence, a new credential, and an independent retired
    // credential. Re-enrollment can also put an active row at the legacy ID.
    for (id, active) in [(old_id, reused), (new_id(0), true), (new_id(1), false)] {
        write_row(tx, "main", "passkeys", false, |column| {
            match column.name.as_str() {
                "id" => Value::Blob(id.clone()),
                "version" => Value::Integer(number.max(1)),
                "user_id" if active => Value::Blob(owner.clone()),
                "state" if active => Value::Blob(bytes[..usize::from(bytes[0] % 33)].to_vec()),
                "name" if active => Value::Text("雪".repeat(1 + usize::from(bytes[1] % 42))),
                "created_at" if active => Value::Integer(number),
                "last_used_at" if active && last_used => Value::Integer(number.saturating_add(1)),
                _ if column.nullable => Value::Null,
                name => panic!("unhandled schema 3 passkey column {name}"),
            }
        })?;
    }
    Ok(())
}

pub(super) fn expect_legacy_and_fences(before: &mut Payload) {
    let spent = before.get_mut("main.spent_passkey_challenges").unwrap();
    spent.columns.push("expires_at".into());
    for row in &mut spent.rows {
        row.push(Value::Null);
    }
    before.insert(
        "main.passkey_replay_floor".into(),
        Table {
            columns: vec!["id".into(), "expired_through".into()],
            rows: Vec::new(),
        },
    );
    let opaque = before.remove("main.passkeys").unwrap();
    let id = opaque.columns.iter().position(|name| name == "id").unwrap();
    let version = opaque
        .columns
        .iter()
        .position(|name| name == "version")
        .unwrap();
    let fences = opaque
        .rows
        .iter()
        .map(|row| {
            vec![
                row[id].clone(),
                Value::Null,
                row[version].clone(),
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Null,
            ]
        })
        .collect();
    before.insert("main.legacy_passkeys".into(), opaque);
    before.insert(
        "main.passkeys".into(),
        Table {
            columns: [
                "id",
                "user_id",
                "version",
                "state",
                "name",
                "created_at",
                "last_used_at",
            ]
            .map(str::to_owned)
            .to_vec(),
            rows: fences,
        },
    );
}
