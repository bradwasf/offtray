//! App-only folders over HTTP (ADR 0025): create, rename, reorder, rules
//! with normalization, applyToExisting, the folder view and counts, and the
//! error mapping (`validation_failed`, `conflict`, `not_found`,
//! `unauthenticated`). CSRF and origin checks of these routes are covered
//! for every route by `security_matrix.rs`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use common::TestServer;
use common::http::Resp;
use offtray_contracts::events::{ChangeScope, ServerEvent};
use serde_json::{Value, json};

fn error(r: &Resp, status: u16, code: &str) {
    assert_eq!(r.status, status, "{}", r.text());
    assert_eq!(r.code(), code, "{}", r.text());
}

fn invalid_at(r: &Resp, path: &str) {
    error(r, 400, "validation_failed");
    assert_eq!(
        r.json()["error"]["details"][0]["path"],
        path,
        "{}",
        r.text()
    );
}

#[tokio::test]
async fn folders_rules_views_and_errors() {
    let server = TestServer::start().await;
    let c = server.signed_in().await;
    let mut events = server.state.server_events.subscribe();
    let a = server.seed.account_a.to_string();

    // Create: trimmed, appended last; a taken name (ignoring case) conflicts.
    let r = c
        .post(
            "/api/v1/folders",
            &json!({ "name": "  Receipts ", "skipInbox": true }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let receipts = r.json();
    assert_eq!(receipts["name"], "Receipts");
    assert_eq!(receipts["colorIndex"], 0);
    assert_eq!(receipts["position"], 0);
    assert_eq!(receipts["rules"], json!([]));
    let fid = receipts["id"].as_str().unwrap().to_owned();
    let r = c
        .post(
            "/api/v1/folders",
            &json!({ "name": "RECEIPTS", "skipInbox": false }),
        )
        .await;
    error(&r, 409, "conflict");
    let r = c
        .post(
            "/api/v1/folders",
            &json!({ "name": "   ", "skipInbox": false }),
        )
        .await;
    invalid_at(&r, "name");
    let r = c
        .post(
            "/api/v1/folders",
            &json!({ "name": "Bad\u{7}", "skipInbox": false }),
        )
        .await;
    invalid_at(&r, "name");
    let r = c
        .post(
            "/api/v1/folders",
            &json!({ "name": "Colour", "colorIndex": 99, "skipInbox": false }),
        )
        .await;
    error(&r, 400, "validation_failed");
    let r = c
        .post(
            "/api/v1/folders",
            &json!({ "name": "Lists", "skipInbox": false }),
        )
        .await;
    assert_eq!(r.status, 200);
    let lists = r.json()["id"].as_str().unwrap().to_owned();
    let changed = std::iter::from_fn(|| events.try_recv().ok()).any(|e| {
        matches!(
            e,
            ServerEvent::Changed {
                scope: ChangeScope::Folders,
                ..
            }
        )
    });
    assert!(changed, "creating a folder emits changed/folders");

    // Update: rename conflicts, reorder, empty patch refused, unknown id 404.
    let path = format!("/api/v1/folders/{lists}");
    let r = c
        .send(&c.req("PATCH", &path).json(&json!({ "name": "receipts" })))
        .await;
    error(&r, 409, "conflict");
    let r = c
        .send(
            &c.req("PATCH", &path)
                .json(&json!({ "position": 0, "colorIndex": 3 })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.json()["position"], 0);
    assert_eq!(r.json()["colorIndex"], 3);
    let r = c.send(&c.req("PATCH", &path).json(&json!({}))).await;
    error(&r, 400, "validation_failed");
    let r = c
        .send(
            &c.req("PATCH", "/api/v1/folders/fld-unknown")
                .json(&json!({ "name": "X" })),
        )
        .await;
    error(&r, 404, "not_found");
    let r = c.get("/api/v1/folders").await;
    let names: Vec<Value> = r.json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].clone())
        .collect();
    assert_eq!(names, vec![json!("Lists"), json!("Receipts")]);

    // Rules: normalized values, per-kind validation, duplicates conflict.
    let rules = format!("/api/v1/folders/{fid}/rules");
    for (kind, value) in [
        ("sender", "not an address"),
        ("sender", "@example.org"),
        ("domain", "someone@example.org"),
        ("domain", "localhost"),
        ("domain", "exa mple.org"),
        ("topic", "spam"),
        ("topic", "   "),
    ] {
        let r = c
            .post(
                &rules,
                &json!({ "kind": kind, "value": value, "accountId": null }),
            )
            .await;
        invalid_at(&r, "value");
    }
    let r = c
        .post(
            &rules,
            &json!({ "kind": "domain", "value": " Example.ORG. ", "accountId": null }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.json()["rule"]["value"], "example.org");
    assert_eq!(r.json()["rule"]["accountId"], Value::Null);
    assert_eq!(r.json()["filedConversations"], 0);
    let domain_rule = r.json()["rule"]["id"].as_str().unwrap().to_owned();
    let r = c
        .post(
            &rules,
            &json!({ "kind": "domain", "value": "example.org", "accountId": null }),
        )
        .await;
    error(&r, 409, "conflict");
    // The same value in another folder is the same rule: still a conflict.
    let r = c
        .post(
            &format!("/api/v1/folders/{lists}/rules"),
            &json!({ "kind": "domain", "value": "EXAMPLE.org", "accountId": null }),
        )
        .await;
    error(&r, 409, "conflict");
    let r = c
        .post(
            &rules,
            &json!({ "kind": "topic", "value": "newsletter", "accountId": "acc-unknown" }),
        )
        .await;
    error(&r, 404, "not_found");
    let r = c
        .post(
            "/api/v1/folders/fld-unknown/rules",
            &json!({ "kind": "topic", "value": "newsletter", "accountId": null }),
        )
        .await;
    error(&r, 404, "not_found");

    // applyToExisting files the seeded inbox conversation from sender@example.org.
    let r = c
        .post(
            &rules,
            &json!({
                "kind": "sender",
                "value": "Sender@Example.org",
                "accountId": a,
                "applyToExisting": true,
            }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.json()["rule"]["value"], "sender@example.org");
    assert_eq!(r.json()["filedConversations"], 1);
    let sender_rule = r.json()["rule"]["id"].as_str().unwrap().to_owned();
    let conv = server.seed.conv_a.to_string();
    let seen: Vec<ServerEvent> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    assert!(seen.iter().any(|e| matches!(
        e,
        ServerEvent::Changed { scope: ChangeScope::Conversations, conversation_ids: Some(ids), .. }
            if ids.iter().any(|i| i.as_str() == conv)
    )));

    // The folder view lists it, the Inbox no longer does (skipInbox), and
    // counts list every folder.
    let r = c
        .get(&format!("/api/v1/conversations?folderId={fid}&limit=20"))
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let items = r.json()["items"].as_array().unwrap().clone();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], conv.as_str());
    assert_eq!(items[0]["folderId"], fid.as_str());
    let r = c.get("/api/v1/conversations?view=inbox&limit=20").await;
    assert!(
        !r.json()["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == conv.as_str())
    );
    let r = c.get("/api/v1/conversations/counts").await;
    assert_eq!(r.status, 200);
    let counts = r.json();
    assert!(counts["folders"].get(&fid).is_some(), "{counts}");
    assert_eq!(counts["folders"][&lists], 0);
    let r = c
        .get("/api/v1/conversations?folderId=fld-unknown&limit=20")
        .await;
    error(&r, 404, "not_found");
    let r = c
        .get(&format!(
            "/api/v1/conversations?folderId={fid}&view=inbox&limit=20"
        ))
        .await;
    error(&r, 400, "validation_failed");
    let r = c.get("/api/v1/folders").await;
    let listed = r.json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["id"] == fid.as_str())
        .unwrap()
        .clone();
    assert_eq!(listed["totalCount"], 1);
    assert_eq!(listed["rules"].as_array().unwrap().len(), 2);

    // Deleting a rule keeps what it filed; a rule of another folder is 404.
    let r = c
        .send(&c.req(
            "DELETE",
            &format!("/api/v1/folders/{lists}/rules/{sender_rule}"),
        ))
        .await;
    error(&r, 404, "not_found");
    let r = c
        .send(&c.req("DELETE", &format!("{rules}/{sender_rule}")))
        .await;
    assert_eq!(r.status, 204, "{}", r.text());
    let r = c
        .send(&c.req("DELETE", &format!("{rules}/{sender_rule}")))
        .await;
    error(&r, 404, "not_found");
    let r = c
        .get(&format!("/api/v1/conversations?folderId={fid}&limit=20"))
        .await;
    assert_eq!(r.json()["items"].as_array().unwrap().len(), 1);

    // Deleting the folder returns its conversations to the Inbox.
    let r = c
        .send(&c.req("DELETE", &format!("/api/v1/folders/{fid}")))
        .await;
    assert_eq!(r.status, 204, "{}", r.text());
    let r = c.get("/api/v1/conversations?view=inbox&limit=20").await;
    assert!(
        r.json()["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == conv.as_str() && i["folderId"].is_null())
    );
    let r = c
        .send(&c.req("DELETE", &format!("/api/v1/folders/{fid}")))
        .await;
    error(&r, 404, "not_found");
    let r = c
        .send(&c.req("DELETE", &format!("{rules}/{domain_rule}")))
        .await;
    error(&r, 404, "not_found");

    // Without a session nothing is listed or changed.
    let anon = server.client();
    error(&anon.get("/api/v1/folders").await, 401, "unauthenticated");
    error(
        &anon
            .post(
                "/api/v1/folders",
                &json!({ "name": "Nope", "skipInbox": false }),
            )
            .await,
        401,
        "unauthenticated",
    );
    server.stop().await;
}

#[tokio::test]
async fn the_folder_limit_is_a_conflict() {
    let server = TestServer::start().await;
    let c = server.signed_in().await;
    for i in 0..100 {
        let r = c
            .post(
                "/api/v1/folders",
                &json!({ "name": format!("Folder {i}"), "skipInbox": false }),
            )
            .await;
        assert_eq!(r.status, 200, "{i}: {}", r.text());
    }
    let r = c
        .post(
            "/api/v1/folders",
            &json!({ "name": "One too many", "skipInbox": false }),
        )
        .await;
    error(&r, 409, "conflict");
    assert_eq!(
        c.get("/api/v1/folders").await.json()["items"]
            .as_array()
            .unwrap()
            .len(),
        100
    );
    server.stop().await;
}
