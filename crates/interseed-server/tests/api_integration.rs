use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use interseed_core::{ItemMetadata, ItemState, NewDiscoveredItem, NewFileTask, SecretBox, Store};
use interseed_server::{AppState, REDACTED_SECRET, build_router};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use tokio::net::TcpListener;

async fn spawn_test_server() -> (String, AppState) {
    let secret = Arc::new(SecretBox::generate());
    let store = Store::open_in_memory(Some(secret)).await.unwrap();
    let state = AppState::init(store).await.unwrap();
    let app = build_router(state.clone(), false);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    (format!("http://{addr}"), state)
}

#[tokio::test]
async fn profiles_crud_redacts_secrets_and_preserves_on_update() {
    let (base, state) = spawn_test_server().await;
    let client = Client::new();
    let tmp = tempfile::tempdir().unwrap();

    // Create profile with sensitive credentials
    let create_resp = client
        .post(format!("{base}/api/v1/profiles"))
        .json(&json!({
            "name": "Ultra.cc TV",
            "enabled": true,
            "source_config": {
                "kind": "qbittorrent",
                "base_url": "https://box.usbx.me/qbittorrent",
                "username": "alice",
                "password": "qbit-secret-password",
                "remote_path_from": "/home/alice/downloads",
                "remote_path_to": "downloads"
            },
            "transport_config": {
                "kind": "webdav",
                "base_url": "https://box.usbx.me/webdav",
                "username": "alice",
                "password": "webdav-secret-password"
            },
            "verifier_config": {
                "kind": "size_only"
            },
            "staging_dir": tmp.path().join("staging"),
            "destination_dir": tmp.path().join("dest"),
            "archive_policy": "keep_archives",
            "auto_extract": true,
            "file_excludes": ["**/Sample/**"]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let created: Value = create_resp.json().await.unwrap();
    let profile_id = created["id"].as_str().unwrap().to_string();

    // API response MUST redact passwords
    assert_eq!(created["source_config"]["password"], REDACTED_SECRET);
    assert_eq!(created["transport_config"]["password"], REDACTED_SECRET);
    assert_eq!(created["transport_config"]["username"], "alice");

    // Updating profile while echoing redacted placeholder must preserve stored secrets
    let put_resp = client
        .put(format!("{base}/api/v1/profiles/{profile_id}"))
        .json(&json!({
            "name": "Ultra.cc TV Updated",
            "enabled": true,
            "source_config": created["source_config"],
            "transport_config": created["transport_config"],
            "verifier_config": created["verifier_config"],
            "staging_dir": tmp.path().join("staging"),
            "destination_dir": tmp.path().join("dest"),
            "archive_policy": "discard_archives",
            "auto_extract": true,
            "file_excludes": ["**/Sample/**"]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(put_resp.status(), StatusCode::OK);

    // Verify underlying SQLite decrypted value still holds the original secret
    let stored = state
        .store()
        .get_profile(&profile_id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        stored
            .transport_config_json
            .contains("webdav-secret-password")
    );
    assert!(stored.source_config_json.contains("qbit-secret-password"));
}

#[tokio::test]
async fn rules_preview_items_chunks_and_recovery_actions_work() {
    let (base, state) = spawn_test_server().await;
    let client = Client::new();
    let tmp = tempfile::tempdir().unwrap();
    let staging = tmp.path().join("staging");
    let dest = tmp.path().join("dest");
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::create_dir_all(&dest).unwrap();

    // Create a profile
    let profile: Value = client
        .post(format!("{base}/api/v1/profiles"))
        .json(&json!({
            "name": "LocalTest",
            "source_config": { "kind": "directory", "remote_root": "/" },
            "transport_config": { "kind": "webdav", "base_url": "http://127.0.0.1:9" },
            "verifier_config": { "kind": "size_only" },
            "staging_dir": staging,
            "destination_dir": dest
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pid = profile["id"].as_str().unwrap();

    // Create an auto-queue rule
    let rule_resp = client
        .post(format!("{base}/api/v1/profiles/{pid}/rules"))
        .json(&json!({
            "name": "1080p AutoQueue",
            "action": "auto_queue",
            "priority": 10,
            "matcher": {
                "name_glob": "*1080p*",
                "required_tags": [],
                "excluded_tags": []
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(rule_resp.status(), StatusCode::CREATED);

    // Seed a discovered item + file task + chunk ledger
    let (item, _) = state
        .store()
        .upsert_discovered_item(&NewDiscoveredItem {
            profile_id: pid.to_string(),
            external_id: "ext-1".into(),
            name: "Show.S01E01.1080p.mkv".into(),
            remote_root: "tv/Show.S01E01.1080p.mkv".into(),
            total_size: 200,
            metadata: ItemMetadata::default(),
        })
        .await
        .unwrap();
    let tasks = state
        .store()
        .create_file_tasks(
            &item.id,
            &[NewFileTask {
                relative_path: "Show.S01E01.1080p.mkv".into(),
                remote_path: "tv/Show.S01E01.1080p.mkv".into(),
                size: 200,
                remote_mtime: None,
                remote_etag: None,
                chunk_size: 100,
            }],
        )
        .await
        .unwrap();
    let _ledger = state
        .store()
        .chunk_ledger(&tasks[0].id, 200, 100)
        .await
        .unwrap();

    // Preview rules against discovered items
    let preview: Vec<Value> = client
        .post(format!("{base}/api/v1/profiles/{pid}/rules/preview"))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(preview.len(), 1);
    assert_eq!(preview[0]["matched_rule_name"], "1080p AutoQueue");
    assert_eq!(preview[0]["action"]["kind"], "auto_queue");

    // Fetch chunk map for UI
    let chunks_resp: Value = client
        .get(format!("{base}/api/v1/items/{}/chunks", item.id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        chunks_resp["files"][0]["chunks"].as_array().unwrap().len(),
        2
    );

    // Queue -> Pause -> Resync
    let q_resp = client
        .post(format!("{base}/api/v1/items/{}/queue", item.id))
        .json(&json!({ "priority": 25 }))
        .send()
        .await
        .unwrap();
    assert_eq!(q_resp.status(), StatusCode::OK);
    let q_item: Value = q_resp.json().await.unwrap();
    assert_eq!(q_item["state"], "queued");
    assert_eq!(q_item["priority"], 25);

    let p_item: Value = client
        .post(format!("{base}/api/v1/items/{}/pause", item.id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(p_item["state"], "paused");

    // Simulate a Failed extraction with staged files, then test Commit As-Is recovery
    state
        .store()
        .transition_item_state(&item.id, ItemState::Failed, Some("corrupt rar"))
        .await
        .unwrap();
    let staged_payload = staging.join(&item.id).join(&item.name);
    std::fs::create_dir_all(staged_payload.parent().unwrap()).unwrap();
    std::fs::write(&staged_payload, b"raw-video-bytes").unwrap();

    let commit_resp = client
        .post(format!("{base}/api/v1/items/{}/commit-as-is", item.id))
        .send()
        .await
        .unwrap();
    assert_eq!(commit_resp.status(), StatusCode::OK);
    let committed: Value = commit_resp.json().await.unwrap();
    assert_eq!(committed["state"], "committed");
    assert!(dest.join(&item.name).exists());

    // Delete Local removes destination file while preserving Committed state
    let del_resp: Value = client
        .delete(format!("{base}/api/v1/items/{}/local", item.id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(del_resp["removed_paths"].as_array().unwrap().len(), 1);
    assert!(!dest.join(&item.name).exists());
    let after_del = state.store().get_item(&item.id).await.unwrap().unwrap();
    assert_eq!(after_del.state, ItemState::Committed);
}

#[tokio::test]
async fn forms_auth_api_key_sse_and_embedded_spa_work() {
    let (base, _state) = spawn_test_server().await;
    let client = Client::builder().cookie_store(true).build().unwrap();

    // Embedded SPA serves index.html at root and client-side routes
    let spa_resp = client.get(format!("{base}/")).send().await.unwrap();
    assert_eq!(spa_resp.status(), StatusCode::OK);
    let html = spa_resp.text().await.unwrap();
    assert!(html.contains("<div id=\"root\">"));

    // Status works when AuthMode::None
    let st_resp = client
        .get(format!("{base}/api/v1/status"))
        .send()
        .await
        .unwrap();
    assert_eq!(st_resp.status(), StatusCode::OK);

    // Enable Forms auth with Argon2id password
    let settings: Value = client
        .put(format!("{base}/api/v1/settings"))
        .json(&json!({
            "auth": {
                "mode": "forms",
                "username": "admin",
                "new_password": "correct-horse-battery-staple"
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let api_key = settings["auth"]["api_key"].as_str().unwrap().to_string();

    // Unauthenticated client is rejected with 401
    let unauth_client = Client::new();
    let unauth_resp = unauth_client
        .get(format!("{base}/api/v1/status"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);

    // X-Api-Key grants access
    let key_resp = unauth_client
        .get(format!("{base}/api/v1/status"))
        .header("X-Api-Key", &api_key)
        .send()
        .await
        .unwrap();
    assert_eq!(key_resp.status(), StatusCode::OK);

    // Forms login sets session cookie and grants access
    let login_resp = client
        .post(format!("{base}/api/v1/auth/login"))
        .json(&json!({
            "username": "admin",
            "password": "correct-horse-battery-staple"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(login_resp.status(), StatusCode::OK);

    let authed_status = client
        .get(format!("{base}/api/v1/status"))
        .send()
        .await
        .unwrap();
    assert_eq!(authed_status.status(), StatusCode::OK);

    // SSE stream pushes live telemetry snapshot
    let sse_resp = client
        .get(format!("{base}/api/v1/events"))
        .send()
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    let mut stream = sse_resp.bytes_stream();
    let first_chunk = tokio::time::timeout(Duration::from_secs(3), stream.next())
        .await
        .expect("SSE event timed out")
        .expect("SSE stream ended")
        .unwrap();
    let text = String::from_utf8_lossy(&first_chunk);
    assert!(
        text.contains("event: telemetry"),
        "unexpected SSE payload: {text}"
    );
    assert!(text.contains("throughput_bytes_per_sec"));
}
