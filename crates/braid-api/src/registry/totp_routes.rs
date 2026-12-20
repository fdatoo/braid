use super::*;
use crate::{
    identity::totp::{EnrollmentSession, RecoveryCodes, TotpDraftId, TotpService},
    request_meta::AuthorizedRequest,
};
use braid_db::Request as DbRequest;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Deserializer, Serializer};
use zeroize::Zeroizing;

#[derive(Clone, Copy)]
pub(crate) struct EnrollmentCall<'a> {
    pub(crate) service: &'a TotpService,
    pub(crate) session: EnrollmentSession<'a>,
    pub(crate) rt: &'a dyn SessionRuntime,
    pub(crate) issuer: &'a str,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct TotpStartReply {
    /// Selector for this session's five-minute draft.
    draft_id: String,
    /// Base32 secret for manual entry: SHA-1, six digits, 30 seconds.
    #[serde(serialize_with = "serialize_secret")]
    #[schemars(with = "String")]
    manual_key: Zeroizing<String>,
    /// Secret QR image. Load directly as an image source, not as HTML.
    #[serde(serialize_with = "serialize_secret")]
    #[schemars(with = "String")]
    qr_image_url: Zeroizing<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct TotpConfirmBody {
    #[serde(deserialize_with = "draft_id")]
    #[schemars(with = "String", regex(pattern = "^[0-9a-f]{32}$"))]
    draft_id: TotpDraftId,
    #[serde(deserialize_with = "confirmation_code")]
    #[schemars(with = "String", regex(pattern = "^[0-9]{6}$"))]
    code: Zeroizing<String>,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct TotpConfirmReply {
    /// These codes are shown only in this response, after enrollment commits.
    #[serde(serialize_with = "serialize_recovery_codes")]
    #[schemars(with = "[String; 10]")]
    recovery_codes: RecoveryCodes,
}

fn serialize_secret<S: Serializer>(secret: &str, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(secret)
}

fn serialize_recovery_codes<S: Serializer>(
    codes: &RecoveryCodes,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(codes.iter())
}

fn draft_id<'de, D: Deserializer<'de>>(input: D) -> Result<TotpDraftId, D::Error> {
    let text = String::deserialize(input)?;
    let invalid = || serde::de::Error::custom("invalid TOTP draft selector");
    if text.bytes().any(|b| b.is_ascii_uppercase()) {
        return Err(invalid());
    }
    let mut bytes = [0; 16];
    hex::decode_to_slice(text, &mut bytes).map_err(|_| invalid())?;
    Ok(TotpDraftId::from_bytes(bytes))
}

fn confirmation_code<'de, D: Deserializer<'de>>(input: D) -> Result<Zeroizing<String>, D::Error> {
    let code = Zeroizing::new(String::deserialize(input)?);
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(serde::de::Error::custom("invalid TOTP confirmation format"));
    }
    Ok(code)
}

pub(super) async fn load_totp_owner<'a>(
    services: &Services<'a, impl Db>,
    ctx: &LoadContext<'_>,
    _body: &impl Sync,
) -> Result<Option<Loaded<'a, EnrollmentCall<'a>>>, ErrorCode> {
    let enrollment = services.enrollment.ok_or(ErrorCode::Unavailable)?;
    Ok(Some(Loaded {
        value: enrollment,
        resource: Resource {
            principal: ctx.principal,
            ..Resource::new(Target::Account(enrollment.session.account.id))
        },
        visibility: None,
    }))
}

pub(super) async fn start_totp(
    _services: &Services<'_, impl Db>,
    _request: &AuthorizedRequest<'_>,
    enrollment: EnrollmentCall<'_>,
    _body: NoBody,
) -> Result<TotpStartReply, ErrorCode> {
    let (id, provisioning) = enrollment
        .service
        .begin_enrollment(enrollment.session, enrollment.issuer, enrollment.rt)
        .map_err(|_| ErrorCode::Unavailable)?
        .ok_or(ErrorCode::Unauthenticated)?;
    Ok(TotpStartReply {
        draft_id: hex::encode(id.as_bytes()),
        manual_key: Zeroizing::new(provisioning.manual_key().to_owned()),
        qr_image_url: Zeroizing::new(format!(
            "data:image/svg+xml,{}",
            utf8_percent_encode(provisioning.qr_svg(), NON_ALPHANUMERIC)
        )),
    })
}

pub(super) async fn confirm_totp(
    services: &Services<'_, impl Db>,
    request: &AuthorizedRequest<'_>,
    enrollment: EnrollmentCall<'_>,
    body: TotpConfirmBody,
) -> Result<TotpConfirmReply, ErrorCode> {
    let recovery_codes = enrollment
        .service
        .confirm_enrollment(
            services.db,
            DbRequest {
                id: request.metadata.id,
            },
            enrollment.session,
            body.draft_id,
            &body.code,
            enrollment.rt,
        )
        .await
        // An unknown commit outcome is not permission to reissue plaintext.
        .map_err(|_| ErrorCode::Unavailable)?
        .ok_or(ErrorCode::Conflict)?;
    Ok(TotpConfirmReply { recovery_codes })
}

#[cfg(test)]
pub(super) fn totp_confirm_fixture(actor: &Actor) -> Replay<'_> {
    let mut fixture = browser_session_fixture(actor);
    fixture.request.body = br#"{"draft_id":"11111111111111111111111111111111","code":"123456"}"#;
    fixture
}
