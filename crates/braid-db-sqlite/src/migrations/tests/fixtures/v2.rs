//! Schema 2 also admits sessions upgraded from schema 1, with no client.

use super::*;

pub(super) fn cases() -> impl Strategy<Value = (v1::Case, bool, &'static str)> {
    (
        v1::cases(),
        any::<bool>(),
        prop_oneof![Just(""), Just("Mobile browser")],
    )
}

pub(super) fn populate(
    tx: &Transaction<'_>,
    case: &v1::Case,
    historical_activity: bool,
    device: &str,
) -> Result<(), DbError> {
    v1::populate_with_session_columns(
        tx,
        case,
        "passkeys",
        session_columns(historical_activity, device),
    )
}

pub(super) fn session_columns(
    historical_activity: bool,
    device: &str,
) -> impl Fn(&str, bool, i64) -> Option<Value> {
    move |column, new_grant, number| {
        Some(match column {
            "last_used_at" if new_grant || historical_activity => {
                Value::Integer(number.min(i64::MAX - 1))
            }
            "device_description" if new_grant => Value::Text(device.into()),
            "ip_address" if new_grant => Value::Text("2001:db8::1".into()),
            "last_used_at" | "device_description" | "ip_address" => Value::Null,
            _ => return None,
        })
    }
}

pub(super) fn expect_unknown_metadata(before: &mut Payload) {
    let sessions = before.get_mut("main.web_sessions").unwrap();
    sessions
        .columns
        .extend(["last_used_at", "device_description", "ip_address"].map(str::to_owned));
    for row in &mut sessions.rows {
        row.extend([Value::Null, Value::Null, Value::Null]);
    }
}
