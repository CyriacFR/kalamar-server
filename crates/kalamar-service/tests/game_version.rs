//! Protocol 1.1.15: a server that plays one game version (`[game] version`), through the HTTP API on 127.0.0.1 with a
//! manual clock. The version is the `game/<X.Y.Z>` token of the `build` a launcher declares (launchers up to 0.3.11
//! send `kalamar/<version> runtime/<commit> game/11.3.0`); only that version is kept, never `build`. Without the
//! setting nothing changes; with it, a player whose launcher declares another version or none is refused by rooms,
//! queues, activities and the stands with the item `game_version:<version>`, and a queue never pairs one.

use std::sync::Arc;

use kalamar_service::clock::ManualClock;
use kalamar_service::config::Config;
use serde_json::{Value, json};

const OLD: &str = "kalamar/0.3.11 runtime/4cb0304a1b2c game/11.3.0";
const NEW: &str = "kalamar/0.4.0 runtime/0123456789ab game/12.0.1";
const ITEM: &str = "game_version:12.0.1";

fn config(version: Option<&str>) -> toml::Table {
    let game = version
        .map(|v| format!("[game]\nversion = \"{v}\"\n"))
        .unwrap_or_default();
    format!(
        r#"
[server]
name = "Versions"
api_url = "http://127.0.0.1/api"
production = false
database = ":memory:"
privacy_url = "https://example.invalid/privacy"
operator = {{ name = "T", contact = "mailto:t@example.invalid" }}
[features]
test_clock = true
activities = true
series = true
spectators = true
[auth.dev]
enabled = true
[[relays]]
host = "127.0.0.1"
[rate_limits]
per_ip_rps = 10000.0
per_ip_burst = 10000.0
per_user_rps = 10000.0
per_user_burst = 10000.0
auth_per_ip_per_min = 100000.0
accounts_per_ip_per_day = 0.0
room_starts_per_hour = 0.0
room_join_per_min = 10000.0
spectate_per_min = 10000.0
[[ladders]]
id = "duel"
name = {{ en = "Duel" }}
[[queues]]
id = "duel"
name = {{ en = "Duel" }}
teams = [1, 1]
pool = [{{ mode = "turf" }}]
result_policy = "standard"
spectators = {{ seats = 2, who = "anyone" }}
[rooms]
modes = ["turf"]
teams_choices = [[1, 1], [2, 2]]
default_teams = [2, 2]
result_policy = "casual"
[rooms.spectators]
max = 2
default = 1
who = ["anyone"]
[[activities]]
id = "bo1"
kind = "duel_series"
title = {{ en = "One game" }}
best_of = 1
mode = "turf"
result_policy = "standard"
[[activities]]
id = "cup"
kind = "tournament"
title = {{ en = "Cup" }}
size = 2
best_of = 1
mode = "turf"
result_policy = "standard"
{game}"#
    )
    .parse()
    .expect("toml")
}

struct Server {
    running: kalamar_service::app::Running,
    base: String,
    http: reqwest::Client,
}

struct P {
    token: String,
    id: String,
}

async fn start(version: Option<&str>) -> Server {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let cfg = with_port(config(version), port);
    let st = kalamar_service::app::build_state(cfg, Arc::new(ManualClock::new(1_800_000_000))).unwrap();
    let running = kalamar_service::app::start(st, listener, std::future::pending())
        .await
        .unwrap();
    let base = running.base_url();
    Server {
        running,
        base,
        http: reqwest::Client::new(),
    }
}

fn with_port(mut doc: toml::Table, port: u16) -> Config {
    doc["server"]
        .as_table_mut()
        .unwrap()
        .insert("api_url".into(), format!("http://127.0.0.1:{port}/api").into());
    toml::Value::Table(doc).try_into().unwrap()
}

impl Server {
    async fn call(&self, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let mut rb = self.http.request(
            reqwest::Method::from_bytes(method.as_bytes()).unwrap(),
            format!("{}{path}", self.base),
        );
        if let Some(t) = token {
            rb = rb.bearer_auth(t);
        }
        if let Some(b) = body {
            rb = rb.header("content-type", "application/json").body(b.to_string());
        }
        let r = rb.send().await.unwrap();
        let status = r.status().as_u16();
        (status, r.json::<Value>().await.unwrap_or(Value::Null))
    }

    async fn get(&self, p: &P, path: &str) -> (u16, Value) {
        self.call("GET", path, Some(&p.token), None).await
    }

    async fn post(&self, p: &P, path: &str, body: Value) -> (u16, Value) {
        self.call("POST", path, Some(&p.token), Some(body)).await
    }

    /// A player whose launcher declares `build` (`None`: a body without it), with the spectator seat, so that a
    /// refusal names the game version alone.
    async fn player(&self, name: &str, build: Option<&str>) -> P {
        let (s, v) = self
            .call("POST", "/v1/auth/dev/login", None, Some(json!({"username": name})))
            .await;
        assert_eq!(s, 200, "{v}");
        let token = v["access_token"].as_str().unwrap().to_string();
        let (_, me) = self.call("GET", "/v1/me", Some(&token), None).await;
        let p = P {
            token,
            id: me["id"].as_str().unwrap().to_string(),
        };
        self.declare(&p, build).await;
        p
    }

    async fn declare(&self, p: &P, build: Option<&str>) {
        let mut game = json!({"contract": {"id": "lan-auto-match", "version": 1},
            "contracts": [{"id": "lan-auto-match", "versions": [1, 2]}], "modes": ["turf"],
            "engine": {"spectators": true, "spectator_seats": {"max": 2, "host": true}},
            "launcher": {"spectate": [1]}});
        if let Some(b) = build {
            game["build"] = json!(b);
        }
        let (s, v) = self.call("PUT", "/v1/me/game", Some(&p.token), Some(game)).await;
        assert_eq!(s, 204, "{v}");
    }

    async fn clock(&self, secs: i64) {
        let (s, v) = self
            .call("POST", "/v1/_test/clock", None, Some(json!({"advance_s": secs})))
            .await;
        assert_eq!(s, 200, "{v}");
    }

    async fn current(&self, p: &P) -> Value {
        self.get(p, "/v1/matches/current").await.1["match"].clone()
    }

    async fn ticket(&self, p: &P) -> Value {
        self.get(p, "/v1/tickets/current").await.1["ticket"].clone()
    }

    /// A room of `owner`: (id, code).
    async fn room(&self, owner: &P) -> (String, String) {
        let (s, r) = self.post(owner, "/v1/rooms", json!({})).await;
        assert_eq!(s, 201, "{r}");
        (r["id"].as_str().unwrap().into(), r["code"].as_str().unwrap().into())
    }
}

/// The players an `incompatible_game` refusal names, each with its `missing` items.
fn named(v: &Value) -> Vec<(String, Vec<String>)> {
    assert_eq!(v["error"]["code"], "incompatible_game", "{v}");
    v["error"]["details"]["players"]
        .as_array()
        .unwrap_or_else(|| panic!("no details.players: {v}"))
        .iter()
        .map(|p| {
            let items = p["missing"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_str().unwrap().to_string())
                .collect();
            (p["user_id"].as_str().unwrap().to_string(), items)
        })
        .collect()
}

/// Everything the server holds about `p` (`GET /v1/me/export`).
async fn export(s: &Server, p: &P) -> Value {
    let (st, v) = s.get(p, "/v1/me/export").await;
    assert_eq!(st, 200, "{v}");
    v
}

fn requirement<'a>(q: &'a Value, id: &str) -> Option<&'a Value> {
    q["requirements"].as_array()?.iter().find(|r| r["id"] == id)
}

/// Without `[game] version` (every file written before 1.1.15) nothing is asked: players of different versions, and a
/// launcher that names none, share a room, a queue and an activity; meta and the queues say nothing new.
#[tokio::test]
async fn without_the_setting_every_version_plays_together() {
    let s = start(None).await;
    let (_, meta) = s.call("GET", "/v1/meta", None, None).await;
    assert!(meta.get("game").is_none(), "{meta}");
    let old = s.player("old", Some(OLD)).await;
    let new = s.player("new", Some(NEW)).await;
    let none = s.player("none", None).await;
    let odd = s.player("odd", Some("testkit")).await;
    // A room of every kind of declaration starts.
    let (rid, code) = s.room(&old).await;
    for p in [&new, &none, &odd] {
        let (st, v) = s.post(p, "/v1/rooms/join", json!({"code": code})).await;
        assert_eq!(st, 200, "{v}");
        let (st, v) = s
            .post(p, &format!("/v1/rooms/{rid}/ready"), json!({"ready": true}))
            .await;
        assert_eq!(st, 200, "{v}");
    }
    let (st, v) = s.post(&old, &format!("/v1/rooms/{rid}/start"), json!({})).await;
    assert_eq!(st, 201, "{v}");
    // A queue pairs an 11.3.0 player with a 12.0.1 one, and lists no version requirement.
    let a = s.player("qa", Some(OLD)).await;
    let b = s.player("qb", Some(NEW)).await;
    let (_, q) = s.get(&a, "/v1/queues/duel").await;
    assert!(
        q["requirements"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| !r["id"].as_str().unwrap().starts_with("game_version")),
        "{q}"
    );
    assert_eq!(q["eligible"], true, "{q}");
    for p in [&a, &b] {
        let (st, v) = s.post(p, "/v1/queues/duel/tickets", json!({})).await;
        assert_eq!(st, 201, "{v}");
    }
    s.clock(0).await;
    let m = s.current(&a).await;
    assert_eq!(m["state"], "pending_accept", "{m}");
    assert_eq!(s.current(&b).await["id"], m["id"]);
    // An activity takes a player whose launcher names no version.
    let c = s.player("ca", None).await;
    let (st, v) = s.post(&c, "/v1/activities/bo1/actions/find", json!({})).await;
    assert_eq!(st, 200, "{v}");
    s.running.stop();
}

/// The setting is announced in meta, and a declaration keeps only the version: never `build`, never a version the
/// body states in another member, never a malformed one.
#[tokio::test]
async fn the_declaration_keeps_the_version_alone() {
    let s = start(Some("12.0.1")).await;
    let (_, meta) = s.call("GET", "/v1/meta", None, None).await;
    assert_eq!(meta["game"], json!({"version": "12.0.1"}));
    let p = s.player("keeper", None).await;
    let caps = |e: &Value| e["account"]["game_caps"].clone();
    assert_eq!(caps(&export(&s, &p).await)["game_version"], Value::Null);
    // A body that states a version beside `build` is not believed: only `build` names it.
    let mut body = json!({"contract": {"id": "lan-auto-match", "version": 1}, "build": NEW, "game_version": "99.9.9"});
    let (st, v) = s.call("PUT", "/v1/me/game", Some(&p.token), Some(body.clone())).await;
    assert_eq!(st, 204, "{v}");
    let e = export(&s, &p).await;
    assert_eq!(caps(&e)["game_version"], "12.0.1");
    assert!(caps(&e).get("build").is_none(), "{e}");
    let text = e.to_string();
    for part in ["kalamar/0.4.0", "0123456789ab", "99.9.9"] {
        assert!(!text.contains(part), "{part} is kept: {text}");
    }
    // Hostile or malformed builds: accepted (the declaration stays valid), no version kept.
    for build in [
        json!("game/12.0.1 game/12.0.1"),
        json!("game/12.0.1\u{200b}"),
        json!("GAME/12.0.1"),
        json!("exe-1234567-1794346556"),
        json!(format!("{} game/12.0.1", "x".repeat(300))),
        json!(12),
        json!({"game": "12.0.1"}),
        json!(null),
    ] {
        body["build"] = build.clone();
        let (st, v) = s.call("PUT", "/v1/me/game", Some(&p.token), Some(body.clone())).await;
        assert_eq!(st, 204, "{build}: {v}");
        assert_eq!(caps(&export(&s, &p).await)["game_version"], Value::Null, "{build}");
    }
    // A body near the size limit with a version: kept, nothing else of `build`.
    body["build"] = json!(NEW);
    body["options"] = json!({"blob": "o".repeat(40_000)});
    let (st, v) = s.call("PUT", "/v1/me/game", Some(&p.token), Some(body)).await;
    assert_eq!(st, 204, "{v}");
    assert_eq!(caps(&export(&s, &p).await)["game_version"], "12.0.1");
    s.running.stop();
}

/// Rooms: a player whose launcher declares 11.3.0, or no version, can neither create nor join one (in a team or in
/// the stands); the start checks every member again, names only those whose version differs, and starts once they
/// declare the server's version.
#[tokio::test]
async fn rooms_refuse_other_and_undeclared_versions() {
    let s = start(Some("12.0.1")).await;
    let old = s.player("old", Some(OLD)).await;
    let none = s.player("none", None).await;
    let odd = s.player("odd", Some("testkit")).await;
    let owner = s.player("owner", Some(NEW)).await;
    let mate = s.player("mate", Some(NEW)).await;
    let fan = s.player("fan", Some(NEW)).await;
    for p in [&old, &none, &odd] {
        let (st, v) = s.post(p, "/v1/rooms", json!({})).await;
        assert_eq!(st, 409, "{v}");
        assert_eq!(named(&v), vec![(p.id.clone(), vec![ITEM.to_string()])]);
        assert!(v["error"]["text"]["en"].as_str().unwrap().contains("12.0.1"), "{v}");
        assert!(v["error"]["text"]["fr"].is_string(), "{v}");
    }
    let (rid, code) = s.room(&owner).await;
    for (p, seat) in [
        (&old, None),
        (&none, None),
        (&old, Some("spectator")),
        (&none, Some("player")),
    ] {
        let mut body = json!({"code": code});
        if let Some(seat) = seat {
            body["seat"] = json!(seat);
        }
        let (st, v) = s.post(p, "/v1/rooms/join", body).await;
        assert_eq!(st, 409, "{v}");
        assert_eq!(named(&v), vec![(p.id.clone(), vec![ITEM.to_string()])]);
    }
    // Members of the server's version join, in a team and in the stands.
    let (st, v) = s.post(&mate, "/v1/rooms/join", json!({"code": code})).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = s
        .post(&fan, "/v1/rooms/join", json!({"code": code, "seat": "spectator"}))
        .await;
    assert_eq!(st, 200, "{v}");
    for p in [&mate, &fan] {
        let (st, v) = s
            .post(p, &format!("/v1/rooms/{rid}/ready"), json!({"ready": true}))
            .await;
        assert_eq!(st, 200, "{v}");
    }
    // A member's launcher declares another version once in the room (or a reload set the setting): the start names
    // that member alone, the spectator too.
    s.declare(&mate, Some(OLD)).await;
    s.declare(&fan, None).await;
    let (st, v) = s.post(&owner, &format!("/v1/rooms/{rid}/start"), json!({})).await;
    assert_eq!(st, 409, "{v}");
    let mut who = named(&v);
    who.sort();
    let mut expected = vec![
        (mate.id.clone(), vec![ITEM.to_string()]),
        (fan.id.clone(), vec![ITEM.to_string()]),
    ];
    expected.sort();
    assert_eq!(who, expected);
    assert!(s.current(&owner).await.is_null());
    s.declare(&mate, Some(NEW)).await;
    s.declare(&fan, Some(NEW)).await;
    let (st, v) = s.post(&owner, &format!("/v1/rooms/{rid}/start"), json!({})).await;
    assert_eq!(st, 201, "{v}");
    assert_eq!(v["state"], "ready", "{v}");
    s.running.stop();
}

/// Queues: the requirement `game_version:12.0.1` is shown to everyone (met or not, the player's own version in the
/// label), a search is refused with it, a party is refused for one member, and the matchmaker never pairs a player
/// whose declaration changed during the search: that search ends. Players of the server's version are paired.
#[tokio::test]
async fn queues_never_pair_other_versions() {
    let s = start(Some("12.0.1")).await;
    let old = s.player("old", Some(OLD)).await;
    let none = s.player("none", None).await;
    let a = s.player("a", Some(NEW)).await;
    let b = s.player("b", Some(NEW)).await;
    for (p, label) in [
        (&old, "Game version 12.0.1 (yours: 11.3.0)"),
        (&none, "Game version 12.0.1"),
    ] {
        let (_, q) = s.get(p, "/v1/queues/duel").await;
        assert_eq!(q["eligible"], false, "{q}");
        let r = requirement(&q, ITEM).unwrap_or_else(|| panic!("{q}"));
        assert_eq!(r["met"], false);
        assert_eq!(r["label"]["en"], label);
        assert!(r["label"]["fr"].as_str().unwrap().contains("12.0.1"));
        let (st, v) = s.post(p, "/v1/queues/duel/tickets", json!({})).await;
        assert_eq!((st, v["error"]["code"].as_str()), (403, Some("not_eligible")), "{v}");
        let ids: Vec<&str> = v["error"]["details"]["requirements"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec![ITEM], "{v}");
        assert!(s.ticket(p).await.is_null());
    }
    let (_, q) = s.get(&a, "/v1/queues/duel").await;
    assert_eq!(q["eligible"], true, "{q}");
    assert_eq!(requirement(&q, ITEM).unwrap()["met"], true);
    assert_eq!(requirement(&q, ITEM).unwrap()["label"]["en"], "Game version 12.0.1");
    // Two players of the server's version are paired as before.
    for p in [&a, &b] {
        let (st, v) = s.post(p, "/v1/queues/duel/tickets", json!({})).await;
        assert_eq!(st, 201, "{v}");
    }
    s.clock(0).await;
    let m = s.current(&a).await;
    assert_eq!(m["state"], "pending_accept", "{m}");
    assert_eq!(s.current(&b).await["id"], m["id"]);
    // A search whose launcher declares 11.3.0 once it searches is never paired: it ends; the other one waits.
    let c = s.player("c", Some(NEW)).await;
    let d = s.player("d", Some(NEW)).await;
    let (st, v) = s.post(&c, "/v1/queues/duel/tickets", json!({})).await;
    assert_eq!(st, 201, "{v}");
    s.declare(&c, Some(OLD)).await;
    let (st, v) = s.post(&d, "/v1/queues/duel/tickets", json!({})).await;
    assert_eq!(st, 201, "{v}");
    s.clock(0).await;
    assert!(s.current(&c).await.is_null());
    assert!(s.current(&d).await.is_null());
    assert!(s.ticket(&c).await.is_null(), "the stale search ended");
    assert_eq!(s.ticket(&d).await["state"], "searching");
    // A third player of the server's version: paired with the one who waited.
    let e = s.player("e", Some(NEW)).await;
    let (st, v) = s.post(&e, "/v1/queues/duel/tickets", json!({})).await;
    assert_eq!(st, 201, "{v}");
    s.clock(0).await;
    let m = s.current(&d).await;
    assert_eq!(m["state"], "pending_accept", "{m}");
    assert_eq!(s.current(&e).await["id"], m["id"]);
    s.running.stop();
}

/// A reload that sets `[game] version` while players search: the searches of players of another version end at the
/// next pass of the matchmaker, never paired; meta announces the version.
#[tokio::test]
async fn a_reload_that_sets_the_version_ends_other_searches() {
    let s = start(None).await;
    let old = s.player("old", Some(OLD)).await;
    let other = s.player("other", Some(OLD)).await;
    let (st, v) = s.post(&old, "/v1/queues/duel/tickets", json!({})).await;
    assert_eq!(st, 201, "{v}");
    let port: u16 = s.running.addr.port();
    kalamar_service::reload::apply(&s.running.state, with_port(config(Some("12.0.1")), port)).expect("reload");
    let (_, meta) = s.call("GET", "/v1/meta", None, None).await;
    assert_eq!(meta["game"]["version"], "12.0.1");
    // The other 11.3.0 player cannot search any more, and the waiting one is not paired with anyone.
    let (st, v) = s.post(&other, "/v1/queues/duel/tickets", json!({})).await;
    assert_eq!(st, 403, "{v}");
    s.clock(0).await;
    assert!(s.ticket(&old).await.is_null());
    assert!(s.current(&old).await.is_null());
    s.running.stop();
}

/// Activities and the stands: entering a duel series or a tournament is refused with the requirement; a waiting
/// player whose declaration changed is never paired; a place in the stands of a queue match is refused (and the
/// list of watchable matches says why), while players of the server's version take it.
#[tokio::test]
async fn activities_and_stands_refuse_other_versions() {
    let s = start(Some("12.0.1")).await;
    let old = s.player("old", Some(OLD)).await;
    for (activity, action) in [("bo1", "find"), ("cup", "register")] {
        let (st, v) = s
            .post(&old, &format!("/v1/activities/{activity}/actions/{action}"), json!({}))
            .await;
        assert_eq!((st, v["error"]["code"].as_str()), (403, Some("not_eligible")), "{v}");
        assert_eq!(v["error"]["details"]["requirements"][0]["id"], ITEM, "{v}");
    }
    // A waiting player who declares 11.3.0 meanwhile leaves the line; the next two play.
    let w = s.player("w", Some(NEW)).await;
    let x = s.player("x", Some(NEW)).await;
    let y = s.player("y", Some(NEW)).await;
    let (st, v) = s.post(&w, "/v1/activities/bo1/actions/find", json!({})).await;
    assert_eq!(st, 200, "{v}");
    s.declare(&w, Some(OLD)).await;
    let (st, v) = s.post(&x, "/v1/activities/bo1/actions/find", json!({})).await;
    assert_eq!(st, 200, "{v}");
    assert!(v["series_id"].is_null(), "not paired with the stale player: {v}");
    assert!(s.current(&w).await.is_null());
    let (st, v) = s.post(&y, "/v1/activities/bo1/actions/find", json!({})).await;
    assert_eq!(st, 200, "{v}");
    assert!(v["series_id"].is_string(), "{v}");
    assert_eq!(s.current(&x).await["id"], s.current(&y).await["id"]);
    // A tournament entrant who declares 11.3.0 before the bracket is drawn leaves it; the cup waits for another.
    let t1 = s.player("t1", Some(NEW)).await;
    let t2 = s.player("t2", Some(NEW)).await;
    let t3 = s.player("t3", Some(NEW)).await;
    let (st, v) = s.post(&t1, "/v1/activities/cup/actions/register", json!({})).await;
    assert_eq!(st, 200, "{v}");
    s.declare(&t1, None).await;
    let (st, v) = s.post(&t2, "/v1/activities/cup/actions/register", json!({})).await;
    assert_eq!(st, 200, "{v}");
    assert!(
        s.current(&t2).await.is_null(),
        "the cup did not start with the stale entrant"
    );
    let (st, v) = s.post(&t3, "/v1/activities/cup/actions/register", json!({})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(s.current(&t2).await["id"], s.current(&t3).await["id"]);
    assert!(s.current(&t1).await.is_null());
    // The stands of a queue match before its launch.
    let a = s.player("qa", Some(NEW)).await;
    let b = s.player("qb", Some(NEW)).await;
    for p in [&a, &b] {
        let (st, v) = s.post(p, "/v1/queues/duel/tickets", json!({})).await;
        assert_eq!(st, 201, "{v}");
    }
    s.clock(0).await;
    let mid = s.current(&a).await["id"].as_str().unwrap().to_string();
    let none = s.player("watcher-none", None).await;
    let (_, list) = s.get(&none, "/v1/spectate").await;
    let item = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["match_id"] == mid.as_str())
        .unwrap_or_else(|| panic!("{list}"));
    assert_eq!(
        (&item["can_take"], &item["why"], &item["missing"]),
        (&json!(false), &json!("incompatible_game"), &json!([ITEM])),
        "{item}"
    );
    for p in [&old, &none] {
        let (st, v) = s.post(p, &format!("/v1/matches/{mid}/spectate"), json!({})).await;
        assert_eq!(st, 409, "{v}");
        assert_eq!(named(&v), vec![(p.id.clone(), vec![ITEM.to_string()])]);
    }
    let fan = s.player("watcher-new", Some(NEW)).await;
    let (st, v) = s.post(&fan, &format!("/v1/matches/{mid}/spectate"), json!({})).await;
    assert_eq!(st, 200, "{v}");
    s.running.stop();
}
