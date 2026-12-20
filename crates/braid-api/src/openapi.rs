//! OpenAPI generation from the same routes and Rust types used by dispatch.

use crate::{
    Authentication, CsrfPolicy, Method, ROUTES, Route, RouteSpec,
    registry::BrowserReply,
    request_meta::{DEFAULT_PAGE_SIZE, MAX_CURSOR_BYTES, MAX_IDEMPOTENCY_KEY_BYTES, MAX_PAGE_SIZE},
};
use braid_types::{ApiError, RequestId};
use schemars::{
    Schema, SchemaGenerator,
    generate::SchemaSettings,
    transform::{RecursiveTransform, Transform},
};
use serde_json::{Map, Value, json};

const COMPONENTS: &str = "/components/schemas";
const INPUT_PREFIX: &str = "Input.";

/// Render the checked-in OpenAPI document. The caller owns filesystem I/O.
pub fn render() -> Result<String, serde_json::Error> {
    let mut document = document(ROUTES);
    document.sort_all_objects();
    let mut text = serde_json::to_string_pretty(&document)?;
    text.push('\n');
    Ok(text)
}

pub(crate) fn document(routes: &[Route]) -> Value {
    let settings = SchemaSettings::draft2020_12().with(|s| s.definitions_path = COMPONENTS.into());
    let mut inputs = settings.clone().for_deserialize().into_generator();
    let mut outputs = settings.for_serialize().into_generator();
    let error = outputs.subschema_for::<ApiError>();
    let request_id = outputs.subschema_for::<RequestId>();
    let mut paths = Map::new();
    for route in routes {
        let spec = route.spec();
        let path = paths.entry(spec.path).or_insert_with(|| json!({}));
        let previous = path
            .as_object_mut()
            .expect("a path item is an object")
            .insert(
                method(spec.method).into(),
                operation(spec, &mut inputs, &mut outputs),
            );
        assert!(
            previous.is_none(),
            "duplicate route: {:?} {}",
            spec.method,
            spec.path
        );
    }

    let mut schemas = outputs.take_definitions(false);
    for (name, value) in inputs.take_definitions(false) {
        let schema = input_schema(Schema::try_from(value).expect("definition is a schema"));
        let previous = schemas.insert(format!("{INPUT_PREFIX}{name}"), schema.to_value());
        assert!(
            previous.is_none(),
            "schema name collision: {INPUT_PREFIX}{name}"
        );
    }

    json!({
        "openapi": "3.1.0",
        "info": { "title": "Braid API", "version": "v1" },
        "paths": paths,
        "components": {
            "schemas": schemas,
            "securitySchemes": {
                "bearer": { "type": "http", "scheme": "bearer" },
                "session": {
                    "type": "apiKey", "in": "cookie", "name": "__Host-braid_session",
                    "description": "Secure browser session. Explicit loopback development uses braid_session_dev."
                },
                "pendingPassword": {
                    "type": "apiKey", "in": "cookie", "name": "__Host-braid_pending_password",
                    "description": "Short-lived browser continuation, not a web session."
                },
            },
            "headers": {
                "RequestId": {
                    "description": "Correlates the response with server logs.",
                    "required": true,
                    "schema": request_id,
                },
            },
            "responses": {
                "ApiError": {
                    "description": "An API error. A missing or invisible resource uses the same not_found code.",
                    "headers": request_id_header(),
                    "content": json_content(error.clone()),
                },
                "RateLimited": {
                    "description": "The request exceeded a rate limit.",
                    "headers": {
                        "X-Request-Id": { "$ref": "#/components/headers/RequestId" },
                        "Retry-After": {
                            "description": "Delay in seconds before retrying, supplied by the HTTP rate limiter.",
                            "schema": { "type": "integer", "minimum": 1 },
                        },
                    },
                    "content": json_content(error),
                },
            },
        },
    })
}

fn operation(
    spec: &RouteSpec,
    inputs: &mut SchemaGenerator,
    outputs: &mut SchemaGenerator,
) -> Value {
    let mut operation = json!({
        "operationId": spec.operation_id,
        "parameters": parameters(spec),
        "security": security(spec.authentication),
        "x-braid-action": format!("{:?}", spec.action),
        "x-braid-body-cap": spec.body_cap,
        "x-braid-deadline-ms": spec.deadline.as_millis(),
        "x-braid-rate-class": format!("{:?}", spec.rate),
        "responses": {
            "200": {
                "description": "Success.",
                "headers": request_id_header(),
                "content": response_content(spec, outputs),
            },
            "default": { "$ref": "#/components/responses/ApiError" },
            "429": { "$ref": "#/components/responses/RateLimited" },
        },
    });
    if spec.issues_session {
        let headers = &mut operation["responses"]["200"]["headers"];
        headers["Set-Cookie"] = json!({
            "description": "New browser session cookie, issued after commit.",
            "required": true,
            "schema": { "type": "string" },
        });
        headers["X-CSRF-Token"] = json!({
            "description": "Proof for writes using the new browser session.",
            "required": true,
            "schema": { "type": "string" },
        });
    }
    match spec.csrf {
        CsrfPolicy::SafeMethod => {}
        CsrfPolicy::Required => operation["x-braid-csrf-required"] = json!(true),
        CsrfPolicy::Exempt(reason) => operation["x-braid-csrf-exemption"] = json!(reason),
    }
    if spec.secure_browser_write {
        operation["description"] = json!(
            "Requires HTTPS ingress, the trusted startup Origin and CSRF proof for the current browser session. Query parameters are not accepted."
        );
    }
    let password = matches!(
        spec.authentication,
        Authentication::PasswordSignIn | Authentication::PasswordContinuation
    );
    if matches!(
        spec.authentication,
        Authentication::WebSession | Authentication::SetupToken
    ) || password
    {
        operation["responses"]["200"]["headers"]["Cache-Control"] = json!({
            "required": true, "schema": { "type": "string", "const": "no-store" }
        });
    }
    if password {
        operation["description"] = json!(
            "Requires the trusted startup Origin. Second-factor continuations are only available over HTTPS. Rejected passwords and D47 admission decisions are typed form outcomes; transport and authorization failures use the API error envelope."
        );
        operation["responses"]["200"]["headers"]["Set-Cookie"] = json!({
            "description": "Issues the short-lived continuation for second_factor_required, or the session and a continuation expiry for signed_in.",
            "schema": { "type": "string" }
        });
        operation["responses"]["200"]["headers"]["X-CSRF-Token"] = json!({
            "description": "Present only when signed_in.",
            "schema": { "type": "string", "pattern": "^[a-f0-9]{64}$" }
        });
    }
    match spec.browser_reply {
        BrowserReply::None => {}
        BrowserReply::Csrf => {
            operation["responses"]["200"]["headers"]["X-CSRF-Token"] = json!({
                "description": "Proof for subsequent requests from this browser session.",
                "required": true,
                "schema": { "type": "string", "pattern": "^[a-f0-9]{64}$" }
            });
        }
        BrowserReply::ClearCookie => {
            operation["responses"]["200"]["headers"]["Set-Cookie"] = json!({
                "description": "Expires the signed-out browser's session cookie.",
                "required": true, "schema": { "type": "string" }
            });
        }
    }
    if let Some(request_schema) = spec.request_schema {
        operation["requestBody"] = json!({
            "required": true,
            "content": json_content(input_schema(request_schema(inputs))),
        });
    }
    operation
}

fn method(method: Method) -> &'static str {
    match method {
        Method::Get => "get",
        Method::Head => "head",
        Method::Options => "options",
        Method::Post => "post",
        Method::Put => "put",
        Method::Patch => "patch",
        Method::Delete => "delete",
    }
}

fn path_parameters(path: &str) -> Vec<Value> {
    path.split('/')
        .filter_map(|segment| segment.strip_prefix('{')?.strip_suffix('}'))
        .map(|name| {
            json!({
                "in": "path",
                "name": name,
                "required": true,
                "schema": { "type": "string", "minLength": 1 },
            })
        })
        .collect()
}

fn parameters(spec: &RouteSpec) -> Vec<Value> {
    let mut parameters = path_parameters(spec.path);
    if spec.server_sent_events {
        parameters.push(json!({
            "in": "header",
            "name": "Last-Event-ID",
            "required": false,
            "description": "Exclusive instance sequence. An expired cursor produces a named refetch event.",
            "schema": { "type": "string", "pattern": "^(0|[1-9][0-9]{0,18})$" },
        }));
    }
    if spec.cursor_paged {
        parameters.extend([
            json!({
                "name": "cursor",
                "in": "query",
                "description": format!("Opaque continuation from the previous page, at most {MAX_CURSOR_BYTES} UTF-8 bytes after decoding."),
                "schema": { "type": "string", "minLength": 1, "maxLength": MAX_CURSOR_BYTES,
                            "pattern": r"^[^\x00-\x1f\x7f]+$" },
                "x-braid-max-bytes": MAX_CURSOR_BYTES,
            }),
            json!({
                "name": "limit",
                "in": "query",
                "description": "Maximum number of items to return.",
                "schema": { "type": "integer", "minimum": 1, "maximum": MAX_PAGE_SIZE, "default": DEFAULT_PAGE_SIZE },
            }),
        ]);
        parameters.extend(spec.filters.iter().map(|filter| {
            json!({
                "name": filter.name,
                "in": "query",
                "description": filter.description,
                "schema": (filter.schema)(),
            })
        }));
    }
    if !spec.method.is_safe() {
        let retry_description = if spec.authentication == Authentication::WebSession {
            "Accepted as a request option. Browser session mutations do not persist retry outcomes."
        } else if matches!(
            spec.authentication,
            Authentication::PasswordSignIn | Authentication::PasswordContinuation
        ) {
            "Accepted as a request option. Password attempts are not replayed by key."
        } else {
            "An optional retry key for the same write."
        };
        parameters.push(json!({
            "name": "Idempotency-Key",
            "in": "header",
            "description": retry_description,
            "schema": { "type": "string", "minLength": 1, "maxLength": MAX_IDEMPOTENCY_KEY_BYTES,
                        "pattern": r"^[!-+\x2d-~]+$" },
        }));
    }
    if spec.authentication == Authentication::WebSession && spec.csrf == CsrfPolicy::Required {
        parameters.push(json!({
            "name": "X-CSRF-Token",
            "in": "header",
            "description": "The proof issued for the current browser session.",
            "required": true,
            "schema": { "type": "string", "pattern": "^[a-fA-F0-9]{64}$" },
        }));
    }
    if spec.requires_if_match {
        parameters.push(json!({
            "name": "If-Match",
            "in": "header",
            "required": true,
            "description": "The version being edited, as a strong entity tag containing a decimal unsigned 64-bit integer without leading zeros.",
            "schema": { "type": "string", "pattern": r#"^"(0|[1-9][0-9]{0,19})"$"# },
        }));
    }
    parameters
}

fn security(authentication: Authentication) -> Value {
    match authentication {
        // Setup authenticates with the token published in its request schema.
        Authentication::Public | Authentication::SetupToken | Authentication::PasswordSignIn => {
            json!([])
        }
        Authentication::Optional => json!([{}, {"bearer": []}, {"session": []}]),
        Authentication::Required => json!([{"bearer": []}, {"session": []}]),
        Authentication::WebSession => json!([{"session": []}]),
        Authentication::PasswordContinuation => json!([{"pendingPassword": []}]),
    }
}

fn response_content(spec: &RouteSpec, outputs: &mut SchemaGenerator) -> Value {
    let schema = (spec.response_schema)(outputs);
    if spec.server_sent_events {
        json!({ "text/event-stream": { "schema": schema } })
    } else {
        json_content(schema)
    }
}

fn json_content(schema: Schema) -> Value {
    json!({ "application/json": { "schema": schema } })
}

fn request_id_header() -> Value {
    json!({ "X-Request-Id": { "$ref": "#/components/headers/RequestId" } })
}

// A type used in both directions can have different serialized and
// deserialized fields. Keep their component names and references separate.
fn input_schema(mut schema: Schema) -> Schema {
    let mut namespace = RecursiveTransform(|subschema: &mut Schema| {
        let Some(reference) = subschema.get("$ref").and_then(Value::as_str) else {
            return;
        };
        if let Some(name) = reference.strip_prefix("#/components/schemas/") {
            subschema.insert(
                "$ref".into(),
                json!(format!("#{COMPONENTS}/{INPUT_PREFIX}{name}")),
            );
        }
    });
    namespace.transform(&mut schema);
    schema
}
