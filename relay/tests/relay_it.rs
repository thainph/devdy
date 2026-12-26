//! Integration tests for the relay using a real in-process WebSocket client
//! (`tokio-tungstenite`). The relay binds an ephemeral port (`127.0.0.1:0`) so
//! tests run without any external service or VPS.
//!
//! Model under test: a Host listens on a code for as long as its connection
//! lives; a Controller joins it (latest join wins); any dead connection —
//! closed or silent past the liveness timeout — closes its room and the
//! survivor gets `peer_left`.

use std::time::Duration;

use devdy_relay::config::Config;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

const TEST_TOKEN: &str = "test-secret-token-1234567890";

type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

async fn start_relay() -> String {
    start_relay_with(Duration::from_secs(15), Duration::from_secs(45), 1000).await
}

async fn start_relay_with(
    ping_interval: Duration,
    peer_liveness_timeout: Duration,
    rate_limit_max: u32,
) -> String {
    let config = Config {
        bind: "127.0.0.1:0".to_string(),
        host_token: TEST_TOKEN.to_string(),
        rate_limit_max,
        rate_limit_window: Duration::from_secs(10),
        ping_interval,
        peer_liveness_timeout,
        max_rooms: 256,
        max_message_bytes: 32 * 1024 * 1024,
    };
    let (handle, accept_loop) = devdy_relay::server::serve(config)
        .await
        .expect("relay must bind");
    let addr = handle.local_addr;
    tokio::spawn(accept_loop);
    format!("ws://{addr}")
}

async fn connect(url: &str) -> Ws {
    let (ws, _resp) = connect_async(url).await.expect("client must connect");
    ws
}

async fn send(ws: &mut Ws, v: Value) {
    ws.send(Message::Text(v.to_string()))
        .await
        .expect("send must succeed");
}

/// Read the next JSON frame within `wait`; None on close/timeout. Reading also
/// answers the relay's pings, which keeps this socket alive.
async fn recv_within(ws: &mut Ws, wait: Duration) -> Option<Value> {
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let next = tokio::time::timeout_at(deadline, ws.next()).await;
        match next {
            Ok(Some(Ok(Message::Text(t)))) => return serde_json::from_str(&t).ok(),
            Ok(Some(Ok(Message::Close(_)))) => return None,
            Ok(Some(Ok(_))) => continue,
            Ok(Some(Err(_))) | Ok(None) => return None,
            Err(_) => return None,
        }
    }
}

async fn recv_json(ws: &mut Ws) -> Option<Value> {
    recv_within(ws, Duration::from_secs(2)).await
}

/// Register a Host.
async fn register_host(url: &str) -> Ws {
    let mut ws = connect(url).await;
    send(
        &mut ws,
        json!({ "t": "register_host", "device_id": "dev-1", "auth_token": TEST_TOKEN }),
    )
    .await;
    let ack = recv_json(&mut ws).await.expect("register ack");
    assert_eq!(ack["t"], "control", "register should be acked");
    ws
}

/// Host listens on `code`; returns the room id the next join will get.
async fn listen(host: &mut Ws, code: &str) -> String {
    send(
        host,
        json!({ "t": "create_pair", "pair_code": code, "persistent": true }),
    )
    .await;
    let rr = recv_json(host).await.expect("ack for create_pair");
    assert_eq!(rr["t"], "room_ready");
    assert_eq!(
        rr["code"], "armed",
        "the ack is marked so the host ignores it"
    );
    rr["room_id"].as_str().expect("room_id string").to_string()
}

/// Controller joins `code`; returns (controller socket, room id) after checking
/// both peers got `room_ready`.
async fn join(url: &str, host: &mut Ws, code: &str) -> (Ws, String) {
    let mut ctrl = connect(url).await;
    send(&mut ctrl, json!({ "t": "join", "pair_code": code })).await;
    let c = recv_json(&mut ctrl).await.expect("controller room_ready");
    assert_eq!(c["t"], "room_ready", "got {c}");
    let room = c["room_id"].as_str().unwrap().to_string();
    let h = recv_json(host).await.expect("host room_ready");
    assert_eq!(h["t"], "room_ready");
    assert_eq!(h["room_id"], room.as_str());
    assert!(h.get("code").is_none(), "a real join is not marked armed");
    (ctrl, room)
}

#[tokio::test]
async fn register_ok_and_bad_token_closes() {
    let url = start_relay().await;
    let _host = register_host(&url).await;

    let mut bad = connect(&url).await;
    send(
        &mut bad,
        json!({ "t": "register_host", "device_id": "x", "auth_token": "nope" }),
    )
    .await;
    let err = recv_json(&mut bad).await.expect("error frame");
    assert_eq!(err["code"], "auth_failed");
    assert!(recv_json(&mut bad).await.is_none(), "connection closed");
}

#[tokio::test]
async fn join_without_a_listening_host_is_invalid() {
    let url = start_relay().await;
    let mut ctrl = connect(&url).await;
    send(&mut ctrl, json!({ "t": "join", "pair_code": "nobody" })).await;
    let err = recv_json(&mut ctrl).await.expect("error");
    assert_eq!(err["code"], "pair_invalid");
}

#[tokio::test]
async fn join_uses_the_armed_room_id_and_routes_both_ways() {
    let url = start_relay().await;
    let mut host = register_host(&url).await;
    let armed = listen(&mut host, "code-1").await;
    let (mut ctrl, room) = join(&url, &mut host, "code-1").await;
    assert_eq!(room, armed);

    // Data routes immediately — no handshake_done gate.
    send(
        &mut ctrl,
        json!({ "t": "cmd", "room_id": room, "cipher": "AAA", "seq": 1 }),
    )
    .await;
    let got = recv_json(&mut host).await.expect("host gets cmd");
    assert_eq!(got["t"], "cmd");
    assert_eq!(got["cipher"], "AAA");

    send(
        &mut host,
        json!({ "t": "stream", "room_id": room, "cipher": "BBB", "seq": 1 }),
    )
    .await;
    let got = recv_json(&mut ctrl).await.expect("controller gets stream");
    assert_eq!(got["cipher"], "BBB");
}

#[tokio::test]
async fn data_to_an_unknown_room_is_refused() {
    let url = start_relay().await;
    let mut ctrl = connect(&url).await;
    send(
        &mut ctrl,
        json!({ "t": "cmd", "room_id": "rm_nope", "cipher": "x" }),
    )
    .await;
    let err = recv_json(&mut ctrl).await.expect("error");
    assert_eq!(err["code"], "room_not_found");
    assert_eq!(err["room_id"], "rm_nope");
}

#[tokio::test]
async fn newer_controller_supersedes_the_older_one() {
    let url = start_relay().await;
    let mut host = register_host(&url).await;
    listen(&mut host, "code-2").await;
    let (mut old, room_a) = join(&url, &mut host, "code-2").await;

    let mut new = connect(&url).await;
    send(&mut new, json!({ "t": "join", "pair_code": "code-2" })).await;

    let o = recv_json(&mut old).await.expect("old controller told");
    assert_eq!(o["t"], "error");
    assert_eq!(o["code"], "superseded");
    assert!(
        recv_json(&mut old).await.is_none(),
        "superseded socket is closed"
    );
    let h1 = recv_json(&mut host).await.expect("host peer_left");
    assert_eq!(h1["t"], "peer_left");
    assert_eq!(h1["room_id"], room_a.as_str());
    let h2 = recv_json(&mut host).await.expect("host room_ready");
    assert_eq!(h2["t"], "room_ready");
    let n = recv_json(&mut new).await.expect("new room_ready");
    assert_eq!(n["room_id"], h2["room_id"]);
    assert_ne!(n["room_id"], room_a.as_str());
}

#[tokio::test]
async fn controller_drop_notifies_host_and_rejoin_works() {
    let url = start_relay().await;
    let mut host = register_host(&url).await;
    listen(&mut host, "code-3").await;
    let (ctrl, room) = join(&url, &mut host, "code-3").await;
    drop(ctrl);

    let pl = recv_json(&mut host).await.expect("peer_left");
    assert_eq!(pl["t"], "peer_left");
    assert_eq!(pl["room_id"], room.as_str());

    // The listen survives: a fresh controller joins right away.
    let (_ctrl2, room2) = join(&url, &mut host, "code-3").await;
    assert_ne!(room2, room);
}

#[tokio::test]
async fn host_drop_notifies_controller_and_relisten_restores_join() {
    let url = start_relay().await;
    let mut host = register_host(&url).await;
    listen(&mut host, "code-4").await;
    let (mut ctrl, _room) = join(&url, &mut host, "code-4").await;
    drop(host);

    let pl = recv_json(&mut ctrl).await.expect("peer_left");
    assert_eq!(pl["t"], "peer_left");

    send(&mut ctrl, json!({ "t": "join", "pair_code": "code-4" })).await;
    assert_eq!(recv_json(&mut ctrl).await.unwrap()["code"], "pair_invalid");

    // Host comes back on a new socket.
    let mut host2 = register_host(&url).await;
    listen(&mut host2, "code-4").await;
    let (_c, _r) = join(&url, &mut host2, "code-4").await;
}

#[tokio::test]
async fn new_host_socket_takes_over_a_stale_one() {
    let url = start_relay().await;
    let mut stale = register_host(&url).await;
    listen(&mut stale, "code-5").await;
    let (mut ctrl, _room) = join(&url, &mut stale, "code-5").await;

    // The host reconnected while its old socket is still open (half-open).
    let mut fresh = register_host(&url).await;
    listen(&mut fresh, "code-5").await;
    let pl = recv_json(&mut ctrl)
        .await
        .expect("controller told to re-join");
    assert_eq!(pl["t"], "peer_left");

    send(&mut ctrl, json!({ "t": "join", "pair_code": "code-5" })).await;
    let rr = recv_json(&mut ctrl).await.unwrap();
    assert_eq!(rr["t"], "room_ready");
    let h = recv_json(&mut fresh)
        .await
        .expect("the FRESH host gets the join");
    assert_eq!(h["room_id"], rr["room_id"]);
    drop(stale);
}

#[tokio::test]
async fn revoke_all_ends_the_session() {
    let url = start_relay().await;
    let mut host = register_host(&url).await;
    listen(&mut host, "code-6").await;
    let (mut ctrl, _room) = join(&url, &mut host, "code-6").await;

    send(&mut host, json!({ "t": "revoke", "room_id": "" })).await;
    assert_eq!(recv_json(&mut ctrl).await.unwrap()["t"], "peer_left");
    send(&mut ctrl, json!({ "t": "join", "pair_code": "code-6" })).await;
    assert_eq!(recv_json(&mut ctrl).await.unwrap()["code"], "pair_invalid");
}

#[tokio::test]
async fn listening_on_a_new_code_drops_the_old_session() {
    let url = start_relay().await;
    let mut host = register_host(&url).await;
    listen(&mut host, "old").await;
    let (mut ctrl, _room) = join(&url, &mut host, "old").await;

    listen(&mut host, "new").await;
    assert_eq!(recv_json(&mut ctrl).await.unwrap()["t"], "peer_left");
    send(&mut ctrl, json!({ "t": "join", "pair_code": "old" })).await;
    assert_eq!(recv_json(&mut ctrl).await.unwrap()["code"], "pair_invalid");
}

#[tokio::test]
async fn legacy_resume_is_refused() {
    let url = start_relay().await;
    let mut ctrl = connect(&url).await;
    send(&mut ctrl, json!({ "t": "resume", "resume_token": "rt_x" })).await;
    assert_eq!(
        recv_json(&mut ctrl).await.unwrap()["code"],
        "resume_invalid"
    );
}

#[tokio::test]
async fn silent_controller_is_dropped_by_liveness() {
    let url = start_relay_with(Duration::from_millis(300), Duration::from_secs(2), 1000).await;
    let mut host = register_host(&url).await;
    listen(&mut host, "code-7").await;
    // The controller joins, then never reads or writes again — it never
    // answers pings, exactly like a half-open socket.
    let (ctrl, room) = join(&url, &mut host, "code-7").await;

    let pl = recv_within(&mut host, Duration::from_secs(5))
        .await
        .expect("peer_left");
    assert_eq!(pl["t"], "peer_left");
    assert_eq!(pl["room_id"], room.as_str());
    drop(ctrl);
}

#[tokio::test]
async fn a_peer_that_answers_pings_is_never_dropped() {
    let url = start_relay_with(Duration::from_millis(300), Duration::from_secs(1), 1000).await;
    let mut host = register_host(&url).await;
    listen(&mut host, "code-8").await;
    let (mut ctrl, _room) = join(&url, &mut host, "code-8").await;

    // Both sides only poll (answering pings) for well past the timeout.
    let (h, c) = tokio::join!(
        recv_within(&mut host, Duration::from_secs(3)),
        recv_within(&mut ctrl, Duration::from_secs(3)),
    );
    assert!(h.is_none() && c.is_none(), "no peer_left: {h:?} {c:?}");
}

#[tokio::test]
async fn data_frames_are_not_rate_limited() {
    let url = start_relay_with(Duration::from_secs(15), Duration::from_secs(45), 5).await;
    let mut host = register_host(&url).await;
    listen(&mut host, "code-9").await;
    let (mut ctrl, room) = join(&url, &mut host, "code-9").await;
    for i in 0..50 {
        send(
            &mut host,
            json!({ "t": "stream", "room_id": room, "cipher": "x", "seq": i }),
        )
        .await;
    }
    for _ in 0..50 {
        let f = recv_json(&mut ctrl)
            .await
            .expect("every stream frame arrives");
        assert_eq!(f["t"], "stream");
    }
}

#[tokio::test]
async fn login_slot_is_tagged_and_survives_ending_the_session() {
    let url = start_relay().await;
    let mut host = register_host(&url).await;
    listen(&mut host, "session-code").await;
    send(
        &mut host,
        json!({ "t": "create_pair", "pair_code": "devdy-login", "slot": "login" }),
    )
    .await;
    let ack = recv_json(&mut host).await.unwrap();
    assert_eq!(ack["code"], "armed");
    assert_eq!(ack["slot"], "login");

    let mut ctrl = connect(&url).await;
    send(
        &mut ctrl,
        json!({ "t": "join", "pair_code": "devdy-login" }),
    )
    .await;
    assert_eq!(recv_json(&mut ctrl).await.unwrap()["t"], "room_ready");
    let h = recv_json(&mut host).await.unwrap();
    assert_eq!(h["t"], "room_ready");
    assert_eq!(h["slot"], "login", "the host learns which slot was joined");

    // Ending the session must not drop the login listen.
    send(&mut host, json!({ "t": "revoke", "room_id": "" })).await;
    let mut c2 = connect(&url).await;
    send(&mut c2, json!({ "t": "join", "pair_code": "devdy-login" })).await;
    assert_eq!(recv_json(&mut c2).await.unwrap()["t"], "room_ready");
}

/// Register a Host that announces presence (newer Hosts serving device sync).
async fn register_listed_host(url: &str, device_id: &str, alias: &str) -> Ws {
    let mut ws = connect(url).await;
    send(
        &mut ws,
        json!({
            "t": "register_host", "device_id": device_id, "auth_token": TEST_TOKEN,
            "alias": alias, "app_version": "0.14.0"
        }),
    )
    .await;
    assert_eq!(
        recv_json(&mut ws).await.expect("register ack")["t"],
        "control"
    );
    ws
}

async fn list_hosts(url: &str, token: &str, me: Option<&str>) -> Value {
    let mut ws = connect(url).await;
    let mut frame = json!({ "t": "list_hosts", "auth_token": token });
    if let Some(me) = me {
        frame["device_id"] = json!(me);
    }
    send(&mut ws, frame).await;
    recv_json(&mut ws).await.expect("list_hosts answer")
}

#[tokio::test]
async fn list_hosts_needs_the_host_token() {
    let url = start_relay().await;
    let _a = register_listed_host(&url, "dev-a", "air").await;

    let err = list_hosts(&url, "wrong", None).await;
    assert_eq!(err["t"], "error");
    assert_eq!(err["code"], "auth_failed");
    assert!(err.get("hosts").is_none(), "nothing leaks with the refusal");

    let mut anon = connect(&url).await;
    send(&mut anon, json!({ "t": "list_hosts" })).await;
    assert_eq!(recv_json(&mut anon).await.unwrap()["code"], "auth_failed");
    assert!(recv_json(&mut anon).await.is_none(), "connection closed");
}

#[tokio::test]
async fn list_hosts_returns_only_other_listed_hosts() {
    let url = start_relay().await;
    let _a = register_listed_host(&url, "dev-a", "air").await;
    let b = register_listed_host(&url, "dev-b", "mini").await;
    // An older Host announces no presence and is never listed.
    let _legacy = register_host(&url).await;

    let got = list_hosts(&url, TEST_TOKEN, Some("dev-a")).await;
    assert_eq!(got["t"], "hosts");
    assert_eq!(
        got["hosts"],
        json!([{ "device_id": "dev-b", "alias": "mini", "app_version": "0.14.0" }]),
        "the caller itself and legacy hosts are left out"
    );

    // A host that goes away disappears from the list.
    drop(b);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let got = list_hosts(&url, TEST_TOKEN, Some("dev-a")).await;
    assert_eq!(got["hosts"], json!([]));
}

#[tokio::test]
async fn re_register_without_presence_unlists() {
    let url = start_relay().await;
    let mut a = register_listed_host(&url, "dev-a", "air").await;
    assert_eq!(
        list_hosts(&url, TEST_TOKEN, None).await["hosts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    send(
        &mut a,
        json!({ "t": "register_host", "device_id": "dev-a", "auth_token": TEST_TOKEN }),
    )
    .await;
    assert_eq!(recv_json(&mut a).await.unwrap()["t"], "control");
    assert_eq!(list_hosts(&url, TEST_TOKEN, None).await["hosts"], json!([]));
}

#[tokio::test]
async fn sync_slot_join_never_supersedes_the_remote_session() {
    let url = start_relay().await;
    let mut host = register_listed_host(&url, "dev-a", "air").await;
    listen(&mut host, "session-code").await;
    send(
        &mut host,
        json!({ "t": "create_pair", "pair_code": "devdy-sync-v1/dev-a", "slot": "sync" }),
    )
    .await;
    assert_eq!(recv_json(&mut host).await.unwrap()["slot"], "sync");

    let (mut phone, session_room) = join(&url, &mut host, "session-code").await;

    // Another desktop pulls over the sync slot.
    let mut puller = connect(&url).await;
    send(
        &mut puller,
        json!({ "t": "join", "pair_code": "devdy-sync-v1/dev-a" }),
    )
    .await;
    let pr = recv_json(&mut puller).await.unwrap();
    assert_eq!(pr["t"], "room_ready");
    let sync_room = pr["room_id"].as_str().unwrap().to_string();
    let h = recv_json(&mut host).await.unwrap();
    assert_eq!(h["slot"], "sync");
    assert_eq!(h["room_id"], sync_room.as_str());
    assert_ne!(sync_room, session_room);

    // The phone was not told anything and still routes both ways.
    assert!(
        recv_within(&mut phone, Duration::from_millis(300))
            .await
            .is_none(),
        "phone not superseded"
    );
    send(
        &mut phone,
        json!({ "t": "cmd", "room_id": session_room, "cipher": "P" }),
    )
    .await;
    assert_eq!(recv_json(&mut host).await.unwrap()["cipher"], "P");
    send(
        &mut host,
        json!({ "t": "stream", "room_id": sync_room, "cipher": "S" }),
    )
    .await;
    assert_eq!(recv_json(&mut puller).await.unwrap()["cipher"], "S");

    // The pull ending leaves the session alone.
    drop(puller);
    let pl = recv_json(&mut host).await.unwrap();
    assert_eq!(pl["t"], "peer_left");
    assert_eq!(pl["room_id"], sync_room.as_str());
    send(
        &mut host,
        json!({ "t": "stream", "room_id": session_room, "cipher": "Q" }),
    )
    .await;
    assert_eq!(recv_json(&mut phone).await.unwrap()["cipher"], "Q");
}

/// `register_host` with an instance id; returns the socket and the first answer.
async fn register_instance(url: &str, device_id: &str, instance: &str, alias: &str) -> (Ws, Value) {
    let mut ws = connect(url).await;
    send(
        &mut ws,
        json!({
            "t": "register_host", "device_id": device_id, "instance_id": instance,
            "auth_token": TEST_TOKEN, "alias": alias, "app_version": "0.15.0"
        }),
    )
    .await;
    let first = recv_json(&mut ws).await.expect("register answer");
    (ws, first)
}

#[tokio::test]
async fn another_machine_with_the_same_device_id_is_refused() {
    let url = start_relay().await;
    let (mut a, ack) = register_instance(&url, "dev-x", "run-1", "air").await;
    assert_eq!(ack["t"], "control");
    listen(&mut a, "code-x").await;

    // A copied device id on another machine (other app instance).
    let (mut b, err) = register_instance(&url, "dev-x", "run-2", "air").await;
    assert_eq!(err["t"], "error");
    assert_eq!(err["code"], "device_id_conflict");
    assert!(recv_json(&mut b).await.is_none(), "the newcomer is closed");
    // The first one keeps its listen and its listing.
    let (_ctrl, _room) = join(&url, &mut a, "code-x").await;
    let hosts = list_hosts(&url, TEST_TOKEN, None).await;
    assert_eq!(hosts["hosts"].as_array().unwrap().len(), 1);

    // The same app reconnecting (its old socket still open) is accepted.
    let (_again, ack) = register_instance(&url, "dev-x", "run-1", "air").await;
    assert_eq!(ack["t"], "control");
}

#[tokio::test]
async fn a_listed_alias_taken_by_another_device_is_a_warning() {
    let url = start_relay().await;
    let (_a, ack) = register_instance(&url, "dev-a", "run-a", "Mac Mini").await;
    assert_eq!(ack["t"], "control");
    let (mut b, ack) = register_instance(&url, "dev-b", "run-b", "mac mini").await;
    assert_eq!(ack["t"], "control", "still registered");
    let warn = recv_json(&mut b).await.expect("alias warning");
    assert_eq!(warn["t"], "error");
    assert_eq!(warn["code"], "alias_conflict");
    assert_eq!(warn["alias"], "mac mini");
    assert_eq!(
        list_hosts(&url, TEST_TOKEN, None).await["hosts"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    // Renaming away clears it: a plain ack, no warning.
    send(
        &mut b,
        json!({ "t": "register_host", "device_id": "dev-b", "instance_id": "run-b",
                "auth_token": TEST_TOKEN, "alias": "studio", "app_version": "0.15.0" }),
    )
    .await;
    assert_eq!(recv_json(&mut b).await.unwrap()["t"], "control");
    assert!(recv_within(&mut b, Duration::from_millis(300))
        .await
        .is_none());
}

#[tokio::test]
async fn a_host_whose_sync_listen_is_taken_over_is_told() {
    let url = start_relay().await;
    let (mut a, _) = register_instance(&url, "dev-s", "run-1", "air").await;
    send(
        &mut a,
        json!({ "t": "create_pair", "pair_code": "sync-s", "slot": "sync" }),
    )
    .await;
    assert_eq!(recv_json(&mut a).await.unwrap()["code"], "armed");

    // An older app on another machine with the same device id (no instance id)
    // arms the same code, then quits.
    let mut b = register_host(&url).await;
    send(
        &mut b,
        json!({ "t": "create_pair", "pair_code": "sync-s", "slot": "sync" }),
    )
    .await;
    assert_eq!(recv_json(&mut b).await.unwrap()["code"], "armed");
    let lost = recv_json(&mut a).await.expect("a is told");
    assert_eq!(lost["t"], "error");
    assert_eq!(lost["code"], "listen_superseded");
    assert_eq!(lost["slot"], "sync");
    drop(b);
    tokio::time::sleep(Duration::from_millis(200)).await;

    let mut puller = connect(&url).await;
    send(&mut puller, json!({ "t": "join", "pair_code": "sync-s" })).await;
    assert_eq!(
        recv_json(&mut puller).await.unwrap()["code"],
        "pair_invalid"
    );
    // A arms again: pulls reach it.
    send(
        &mut a,
        json!({ "t": "create_pair", "pair_code": "sync-s", "slot": "sync" }),
    )
    .await;
    assert_eq!(recv_json(&mut a).await.unwrap()["code"], "armed");
    send(&mut puller, json!({ "t": "join", "pair_code": "sync-s" })).await;
    assert_eq!(recv_json(&mut puller).await.unwrap()["t"], "room_ready");
}
