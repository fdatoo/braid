use super::*;
use braid_db::AuditAction;
use futures_util::future::join;
use serde_json::{Value, json};

const PATH: &str = "/api/v1/admin/settings";

async fn send(
    rt: &impl Runtime,
    addr: SocketAddr,
    method: &str,
    headers: &str,
    body: &str,
) -> (u16, Value) {
    let wire = format!(
        "{method} {PATH} HTTP/1.1\r\nHost: localhost\r\n\
         {headers}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len(),
    );
    let response = exchange(rt, addr, &wire).await;
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    let status = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    assert!(head.contains("\r\ncache-control: no-store"));
    assert!(!head.contains("\r\nset-cookie:"));
    (status, serde_json::from_str(body).unwrap())
}

#[test]
fn wa_3_live_instance_settings_require_admin_csrf_and_current_version() {
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    executor.block_on(async {
        let db = MemDb::new(rt.clone());
        let cookies = SessionCookies::default();
        let (admin, session, prepared) = claim(&db, &rt, cookies).await;
        let admin_headers = issue(prepared, &session, rt.now());

        let username = LoginKey::new("member").unwrap();
        let member = UserId::from_timestamp(rt.now(), [4; 10]).unwrap();
        db.create_user(mutation(admin), NewUser {
            id: member, username: username.clone(), email: None,
            password: PasswordHash::from_phc("fixture".into()),
        }).await.unwrap();
        let member_prepared = prepare(cookies, member, &rt, "Member");
        let SignInOutcome::Granted(member_session) = grant_again(
            &db, pending_login_for(&db, &rt, member, username, 8).await, &member_prepared,
        ).await else { panic!("member session was denied") };
        let member_headers = issue(member_prepared, &member_session, rt.now());

        let server = Server::bind(rt.clone(), WEB_ADDR.parse().unwrap(), db.clone(), cookies).await.unwrap();
        let addr = server.local_addr().unwrap();
        let verify = async {
            let cookie = |headers: &HeaderMap| format!("Cookie: {}\r\n", pair(headers));
            let proof = |headers: &HeaderMap| format!("X-CSRF-Token: {}\r\n", csrf(headers));
            let put = |headers: &HeaderMap, version: u8| {
                format!("{}{}If-Match: \"{version}\"\r\n", cookie(headers), proof(headers))
            };
            let initial = r#"{"public_url":"https://forge.example","ssh_host":"ssh.example","ssh_port":22,"content_origin":"https://files.example"}"#;
            let second = r#"{"public_url":"https://forge2.example","ssh_host":"ssh.example","ssh_port":2222}"#;
            let third = r#"{"public_url":"https://forge3.example","ssh_host":"ssh.example","ssh_port":2223}"#;
            let before = db.outbox_head().await.unwrap();
            assert_eq!(send(&rt, addr, "GET", "", "").await.0, 401);
            assert_eq!(send(&rt, addr, "GET", "Authorization: Bearer fixture\r\n", "").await.0, 401);
            assert_eq!(send(&rt, addr, "GET", &cookie(&member_headers), "").await.0, 403);
            assert_eq!(send(&rt, addr, "PUT", &put(&member_headers, 0), initial).await.0, 403);
            assert_eq!(send(&rt, addr, "PUT", &format!("{}If-Match: \"0\"\r\n", cookie(&admin_headers)), initial).await.0, 403);
            assert_eq!(send(&rt, addr, "PUT", &format!("{}{}If-Match: \"0\"\r\n", cookie(&admin_headers), proof(&member_headers)), initial).await.0, 403);
            assert_eq!(send(&rt, addr, "PUT", &format!("{}{}", cookie(&admin_headers), proof(&admin_headers)), initial).await.0, 400);
            assert_eq!(db.outbox_head().await.unwrap(), before);

            let (status, empty) = send(&rt, addr, "GET", &cookie(&admin_headers), "").await;
            assert_eq!(status, 200);
            assert_eq!(empty, json!({
                "version":"0","addresses":null,"reachability":"not_configured",
                "runners":"waiting","agents":"waiting"
            }));
            let (status, saved) = send(&rt, addr, "PUT", &put(&admin_headers, 0), initial).await;
            assert_eq!(status, 200);
            assert_eq!(saved["version"], "1");
            assert_eq!(saved["reachability"], "not_checked");
            assert_eq!(saved["addresses"]["content_origin"], "https://files.example");
            assert_eq!(send(&rt, addr, "PUT", &put(&admin_headers, 0), third).await.0, 409);

            let precondition = put(&admin_headers, 1);
            let (a, b) = join(send(&rt, addr, "PUT", &precondition, second), send(&rt, addr, "PUT", &precondition, third)).await;
            let (winner, stale) = if a.0 == 200 { (a, b) } else { (b, a) };
            assert_eq!((winner.0, stale.0), (200, 409));
            assert_eq!(winner.1["version"], "2");
            assert_eq!(winner.1["runners"], "waiting");
            assert_eq!(winner.1["agents"], "waiting");
            assert!(winner.1["addresses"]["content_origin"].is_null());
            assert_eq!(send(&rt, addr, "GET", &cookie(&admin_headers), "").await, winner);
            let page = || PageRequest { after: before, limit: PageLimit::new(10).unwrap() };
            let audit = db.list_audit(page()).await.unwrap().items;
            let outbox = db.read_outbox(page()).await.unwrap().items;
            assert_eq!(audit.len(), 2);
            assert_eq!(outbox.len(), 2);
            for (entry, event) in audit.iter().zip(outbox) {
                assert_eq!(entry.action, AuditAction::InstanceSettingsSet);
                assert_eq!(entry.actor, Actor::User { user: admin });
                assert_eq!(entry.seq, event.seq);
            }

            db.revoke_web_session(mutation(admin), session.id, session.id).await.unwrap();
            let head = db.outbox_head().await.unwrap();
            assert_eq!(send(&rt, addr, "GET", &cookie(&admin_headers), "").await.0, 401);
            assert_eq!(send(&rt, addr, "PUT", &put(&admin_headers, 2), initial).await.0, 401);
            assert_eq!(db.outbox_head().await.unwrap(), head);
            assert_eq!(db.instance_settings().await.unwrap().unwrap().version, 2);
        };
        assert!(matches!(select(pin!(verify), pin!(server.serve())).await, Either::Left(_)));
    });
}
