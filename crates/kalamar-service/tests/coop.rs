//! Protocol 1.1.16: cooperative matches (one team of 2 to 4 against the game, no winner), through the HTTP API on
//! 127.0.0.1 with a manual clock: a cooperative queue and cooperative rooms beside the ones of two teams. Only
//! launchers that declare `launcher.coop` are seated; the match has no `teams=` in its rules, its record is the
//! cooperative one, it is counted when the reports agree and never rated; a server whose configuration says nothing of
//! it answers as before.

use std::sync::Arc;

use kalamar_service::clock::ManualClock;
use kalamar_service::config::Config;
use serde_json::{Value, json};

const BASE: &str = r#"
[server]
name = "Crews"
api_url = "http://127.0.0.1/api"
production = false
database = ":memory:"
privacy_url = "https://example.invalid/privacy"
operator = { name = "T", contact = "mailto:t@example.invalid" }
[features]
test_clock = true
badges = true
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
[[ladders]]
id = "duel"
name = { en = "Duel" }
[[badges]]
id = "first"
name = { en = "First match" }
rule = "matches:1"
[[queues]]
id = "duel"
name = { en = "Duel" }
teams = [1, 1]
pool = [{ mode = "turf" }]
result_policy = "standard"
[rooms]
modes = ["turf"]
teams_choices = [[1, 1], [2, 2]]
default_teams = [2, 2]
result_policy = "casual"
"#;

const COOP: &str = r#"
[[queues]]
id = "crew"
name = { en = "Crew" }
format = "coop"
players = [2, 4]
shrink_after_s = 60
difficulty = 100
pool = [{ mode = "crew" }]
result_policy = "standard"
[rooms.coop]
modes = ["crew"]
players = [2, 4]
stages = ["Site1", "Site2"]
difficulties = [50, 100, 150]
default_difficulty = 100
result_policy = "standard"
"#;

fn table(extra: &str) -> toml::Table {
    format!("{BASE}{extra}").parse().expect("toml")
}

fn errors(extra: &str) -> Vec<String> {
    match Config::parse(&format!("{BASE}{extra}")) {
        Ok(_) => Vec::new(),
        Err(e) => e.lines().map(str::to_string).collect(),
    }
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

async fn start(extra: &str) -> Server {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut doc = table(extra);
    doc["server"]
        .as_table_mut()
        .unwrap()
        .insert("api_url".into(), format!("http://127.0.0.1:{port}/api").into());
    let cfg: Config = toml::Value::Table(doc).try_into().unwrap();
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

    async fn get(&self, p: &P, path: &str) -> Value {
        self.call("GET", path, Some(&p.token), None).await.1
    }

    async fn post(&self, p: &P, path: &str, body: Value) -> (u16, Value) {
        self.call("POST", path, Some(&p.token), Some(body)).await
    }

    /// A player; `coop`: its launcher declares the cooperative match (with contract 2), else it is a launcher written
    /// before 1.1.16 (contracts 1 and 2, nothing of `launcher.coop`).
    async fn player(&self, name: &str, coop: bool) -> P {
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
        self.declare(&p, coop).await;
        p
    }

    async fn declare(&self, p: &P, coop: bool) {
        let mut game = json!({"contract": {"id": "lan-auto-match", "version": 1},
            "contracts": [{"id": "lan-auto-match", "versions": [1, 2]}],
            "modes": ["turf", "crew"], "stages": ["Site1", "Site2"], "can_select_stage": true,
            "launcher": {"draft": [1], "spectate": [1]}});
        if coop {
            game["launcher"]["coop"] = json!([1]);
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
        self.get(p, "/v1/matches/current").await["match"].clone()
    }

    async fn match_of(&self, p: &P, mid: &str) -> Value {
        self.get(p, &format!("/v1/matches/{mid}")).await
    }

    /// A cooperative room of `players` (the first owns it), started: the match id.
    async fn room_match(&self, players: &[&P], options: Value) -> String {
        let (s, room) = self.post(players[0], "/v1/rooms", json!({"options": options})).await;
        assert_eq!(s, 201, "{room}");
        let rid = room["id"].as_str().unwrap();
        for p in &players[1..] {
            let (s, v) = self.post(p, "/v1/rooms/join", json!({"code": room["code"]})).await;
            assert_eq!(s, 200, "{v}");
            let (s, v) = self
                .post(p, &format!("/v1/rooms/{rid}/ready"), json!({"ready": true}))
                .await;
            assert_eq!(s, 200, "{v}");
        }
        let (s, m) = self
            .post(players[0], &format!("/v1/rooms/{rid}/start"), json!({}))
            .await;
        assert_eq!(s, 201, "{m}");
        m["id"].as_str().unwrap().to_string()
    }

    /// The launcher started the game and mirrored its statuses up to `in-match`.
    async fn in_match(&self, p: &P, mid: &str) {
        let (s, v) = self.post(p, &format!("/v1/matches/{mid}/launch"), json!({})).await;
        assert_eq!(s, 200, "{v}");
        for st in ["booting", "lobby", "in-room", "loading-stage", "in-match"] {
            let (s, v) = self
                .post(
                    p,
                    &format!("/v1/matches/{mid}/status"),
                    json!({"version": 2, "state": st}),
                )
                .await;
            assert_eq!(s, 204, "{v}");
        }
    }

    /// The result file the game of `p` wrote: the team `outcome` in wave `waves`.
    async fn record(&self, p: &P, mid: &str, outcome: &str, waves: usize) -> Value {
        let m = self.match_of(p, mid).await;
        let me = m["you"]["member_name"].clone();
        let level = m["rules"]["difficulty"].as_i64().unwrap_or(10);
        json!({
            "version": 2, "match_id": m["game"]["match_id"], "role": m["you"]["role"], "seat": "player",
            "seat_asked": "player", "round": 1, "mode": m["rules"]["mode"], "outcome": outcome,
            "result_code": if outcome == "cleared" { 2 } else { 4 }, "result_name": "x",
            "stage_id": 7, "stage_scene": m["rules"]["stage"].as_str().unwrap_or("Site1"), "hazard": level,
            "end_utc": 1_800_000_300i64, "waves_reached": waves,
            "waves": (1..=waves).map(|w| json!({"wave": w, "level": 1, "event": 0, "quota": 10 + w, "delivered": 14,
                                                 "appeared": 20, "result_code": 1, "result_name": "x"})).collect::<Vec<_>>(),
            "players": m["participants"].as_array().unwrap().iter().enumerate().map(|(i, x)| json!({
                "name": x["member_name"], "self": x["member_name"] == me, "carried": 3 + i, "collected": 110,
                "special": 77, "disconnected": false, "weapons": [1201]})).collect::<Vec<_>>(),
            "members_at_start": 1, "members_at_end": 1, "settings_ok": true,
            "requested": {"mode": m["rules"]["mode"], "stage": "random", "hazard": level},
        })
    }

    async fn upload(&self, p: &P, mid: &str, body: Value) -> Value {
        let (s, v) = self.post(p, &format!("/v1/matches/{mid}/result"), body).await;
        assert_eq!(s, 200, "{v}");
        v
    }

    async fn error(&self, p: &P, mid: &str, code: &str) -> Value {
        let m = self.match_of(p, mid).await;
        let body = json!({"version": 2, "match_id": m["game"]["match_id"], "error": code, "reason": "test"});
        self.upload(p, mid, body).await
    }

    async fn history(&self, p: &P) -> Value {
        self.get(p, &format!("/v1/users/{}/matches", p.id)).await
    }

    async fn cooldown(&self, p: &P) -> bool {
        self.get(p, "/v1/me").await["restrictions"]
            .as_array()
            .is_some_and(|r| r.iter().any(|x| x["kind"] == "queue_cooldown"))
    }
}

fn keys(v: &Value) -> Vec<String> {
    let mut k: Vec<String> = v.as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
    k.sort();
    k
}

#[tokio::test]
async fn a_configuration_without_it_answers_as_before() {
    let s = start("").await;
    let (a, b) = (s.player("ana", true).await, s.player("bob", false).await);
    let meta = s.call("GET", "/v1/meta", None, None).await.1;
    assert!(
        !meta["features"].as_array().unwrap().iter().any(|f| f == "coop"),
        "{}",
        meta["features"]
    );
    // The room declaration and the queue object have the members of 1.1.15 and no other.
    assert_eq!(
        keys(&meta["rooms"]),
        [
            "idle_close_s",
            "invites",
            "ladder",
            "min_players",
            "options",
            "result_policy"
        ]
    );
    let q = s.get(&a, "/v1/queues/duel").await;
    assert_eq!(
        keys(&q),
        [
            "availability",
            "description",
            "draft",
            "eligible",
            "estimated_wait_s",
            "id",
            "ladder",
            "min_teams",
            "name",
            "order",
            "party",
            "pool",
            "rated",
            "requirements",
            "result_policy",
            "rotation",
            "searching",
            "selection",
            "spectators",
            "teams"
        ]
    );
    assert_eq!(
        (q["teams"].clone(), q["min_teams"].clone()),
        (json!([1, 1]), json!([1, 1]))
    );
    let reqs: Vec<&str> = q["requirements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(reqs, ["game-contract"]);
    // `format` is no option of such a server's rooms.
    let (st, v) = s.post(&a, "/v1/rooms", json!({"options": {"format": "coop"}})).await;
    assert_eq!(
        (st, v["error"]["code"].as_str()),
        (422, Some("validation_failed")),
        "{v}"
    );
    assert_eq!(v["error"]["field"], "/options/format");
    // A room of two teams, as ever: the room object, the rules, the rules string, the outcome.
    let (st, room) = s.post(&a, "/v1/rooms", json!({"options": {"teams": [1, 1]}})).await;
    assert_eq!(st, 201, "{room}");
    assert_eq!(keys(&room["options"]), ["draft", "loadout", "mode", "stage", "teams"]);
    assert!(room.get("players").is_none());
    let rid = room["id"].as_str().unwrap();
    let (st, v) = s.post(&b, "/v1/rooms/join", json!({"code": room["code"]})).await;
    assert_eq!(st, 200, "{v}");
    s.post(&b, &format!("/v1/rooms/{rid}/ready"), json!({"ready": true}))
        .await;
    let (st, m) = s.post(&a, &format!("/v1/rooms/{rid}/start"), json!({})).await;
    assert_eq!(st, 201, "{m}");
    assert_eq!(
        keys(&m["rules"]),
        [
            "ladder",
            "mode",
            "options",
            "rated",
            "result_policy",
            "season",
            "stage",
            "teams"
        ]
    );
    let (na, nb) = (
        m["participants"][0]["member_name"].as_str().unwrap(),
        m["participants"][1]["member_name"].as_str().unwrap(),
    );
    assert_eq!(m["game"]["rules"], format!("players=2,teams={na}:A,{nb}:B,mode=turf"));
    let mid = m["id"].as_str().unwrap();
    for p in [&a, &b] {
        s.in_match(p, mid).await;
    }
    let file = |own: &str, role: &str| {
        json!({"version": 1, "match_id": m["game"]["match_id"], "role": role, "rule": 0, "mode": "turf", "stage_id": 1,
               "stage_scene": "S1", "battle_frames": 10800, "win_team": 0, "winner": "alpha", "deemed_result": -1,
               "teams": [{"team": "alpha", "paint_points": 900, "turf_permille": 600},
                         {"team": "bravo", "paint_points": 500, "turf_permille": 300}],
               "players": [
                   {"name": na, "self": own == na, "team": "alpha", "paint": 900, "kills": 3, "assists": 0, "deaths": 1,
                    "specials": 1, "disconnected": false},
                   {"name": nb, "self": own == nb, "team": "bravo", "paint": 500, "kills": 1, "assists": 0, "deaths": 3,
                    "specials": 0, "disconnected": false}]})
    };
    s.upload(&a, mid, file(na, "host")).await;
    s.upload(&b, mid, file(nb, "join")).await;
    let done = s.match_of(&a, mid).await;
    assert_eq!(
        (done["state"].as_str(), done["outcome"]["winner"].as_str()),
        (Some("completed"), Some("alpha"))
    );
    assert_eq!(
        keys(&done["outcome"]),
        [
            "counted",
            "decision",
            "invalid_reasons",
            "players",
            "rated",
            "rating_changes",
            "record",
            "rematch_id",
            "reports",
            "stats_check",
            "summary",
            "unrated_reason",
            "winner"
        ]
    );
    let h = s.history(&a).await;
    assert_eq!(h["items"][0]["result"], "win");
    assert_eq!(
        keys(&h["items"][0]["rules"]),
        ["ladder", "mode", "rated", "stage", "teams"]
    );
    assert!(h["items"][0].get("coop").is_none());
    s.running.stop();
}

#[tokio::test]
async fn the_declaration_names_cooperative_rooms_and_queues_apart() {
    let s = start(COOP).await;
    let a = s.player("ana", true).await;
    let meta = s.call("GET", "/v1/meta", None, None).await.1;
    assert!(meta["features"].as_array().unwrap().iter().any(|f| f == "coop"));
    // The form of the rooms of two teams is the one of a server without cooperative rooms.
    let plain = start("").await;
    let plain_meta = plain.call("GET", "/v1/meta", None, None).await.1;
    assert_eq!(meta["rooms"]["options"], plain_meta["rooms"]["options"]);
    plain.running.stop();
    let c = &meta["rooms"]["coop"];
    assert_eq!(c["format"], "coop");
    assert_eq!(c["modes"], json!(["crew"]));
    assert_eq!(c["players"], json!({"min": 2, "max": 4}));
    assert_eq!(c["result_policy"], "standard");
    assert_eq!(c["requires"], json!(["launcher:coop", "contract:2"]));
    let fields: Vec<&str> = c["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["key"].as_str().unwrap())
        .collect();
    assert_eq!(fields, ["stage", "difficulty", "password"]);
    assert_eq!(c["options"][1]["choices"], json!([50, 100, 150]));
    assert_eq!(c["options"][1]["default"], 100);
    let q = s.get(&a, "/v1/queues/crew").await;
    assert_eq!(
        (q["format"].as_str(), q["rated"].as_bool()),
        (Some("coop"), Some(false))
    );
    assert_eq!(q["players"], json!({"min": 2, "max": 4}));
    assert_eq!(
        (q["teams"].clone(), q["min_teams"].clone()),
        (json!([4, 0]), json!([2, 0]))
    );
    assert_eq!(q["difficulty"], 100);
    assert!(q["ladder"].is_null() && q["draft"].is_null() && q["spectators"].is_null());
    assert_eq!(q["eligible"], true);
    // The queue of two teams beside it says nothing new.
    let duel = s.get(&a, "/v1/queues/duel").await;
    assert!(duel.get("format").is_none() && duel.get("players").is_none() && duel.get("difficulty").is_none());
    s.running.stop();
}

#[tokio::test]
async fn agreeing_records_are_counted_without_a_winner_or_a_rating() {
    let s = start(COOP).await;
    let (a, b, c) = (
        s.player("ana", true).await,
        s.player("bob", true).await,
        s.player("cleo", true).await,
    );
    let mid = s
        .room_match(
            &[&a, &b, &c],
            json!({"format": "coop", "stage": "Site2", "difficulty": 150}),
        )
        .await;
    let m = s.match_of(&b, &mid).await;
    assert_eq!(m["rules"]["format"], "coop");
    assert_eq!(m["rules"]["teams"], json!([3, 0]));
    assert_eq!(
        (m["rules"]["rated"].as_bool(), m["rules"]["difficulty"].as_i64()),
        (Some(false), Some(150))
    );
    assert!(
        m["participants"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["team"] == "alpha")
    );
    assert_eq!(m["you"]["team"], "alpha");
    assert_eq!(m["game"]["contract"]["version"], 2);
    assert_eq!(m["game"]["rules"], "mode=crew,players=3,stage=Site2,hazard=150");
    assert_eq!(m["game"]["players"], 3);
    for p in [&a, &b, &c] {
        s.in_match(p, &mid).await;
    }
    for p in [&a, &b, &c] {
        let file = s.record(p, &mid, "cleared", 3).await;
        s.upload(p, &mid, file).await;
    }
    let done = s.match_of(&a, &mid).await;
    let o = &done["outcome"];
    assert_eq!(done["state"], "completed", "{done}");
    assert_eq!(
        (o["decision"].as_str(), o["counted"].as_bool()),
        (Some("agreed"), Some(true))
    );
    assert!(o["winner"].is_null() && o["record"].is_null() && o["unrated_reason"].is_null());
    assert_eq!(
        (o["rated"].as_bool(), o["rating_changes"].clone()),
        (Some(false), json!([]))
    );
    assert!(o.get("forfeit").is_none());
    let k = &o["coop"];
    assert_eq!(
        (k["cleared"].as_bool(), k["outcome"].as_str()),
        (Some(true), Some("cleared"))
    );
    assert_eq!(
        (k["waves_reached"].as_i64(), k["difficulty"].as_i64()),
        (Some(3), Some(150))
    );
    assert_eq!(k["stage_scene"], "Site2");
    assert_eq!(
        (k["waves"][2]["quota"].as_i64(), k["waves"][2]["delivered"].as_i64()),
        (Some(13), Some(14))
    );
    assert_eq!(k["waves"][0]["appeared"], 20);
    assert_eq!(
        (k["result_code"].as_i64(), k["waves"][0]["result_code"].as_i64()),
        (Some(2), Some(1))
    );
    assert_eq!(
        (k["members_at_start"].as_i64(), k["members_at_end"].as_i64()),
        (Some(1), Some(1))
    );
    assert_eq!(k["players"].as_array().unwrap().len(), 3);
    assert_eq!(k["players"][0]["user_id"], a.id.as_str());
    assert_eq!(k["players"][1]["carried"], 4);
    assert_eq!(o["stats_check"]["differ"], false);
    // A cleared match is not a win over anyone: the history says `none`, with what the team did.
    let h = s.history(&b).await;
    let item = &h["items"][0];
    assert_eq!(
        (item["result"].as_str(), item["team"].as_str()),
        (Some("none"), Some("alpha"))
    );
    assert_eq!(item["rules"]["format"], "coop");
    assert_eq!(item["stage"], "Site2");
    assert!(
        item["stats"].is_null(),
        "the line of a record of two teams: {}",
        item["stats"]
    );
    assert_eq!(
        item["coop"],
        json!({"cleared": true, "waves_reached": 3, "difficulty": 150,
               "stats": {"carried": 4, "collected": 110, "special": 77, "disconnected": false, "weapons": ["1201"]}})
    );
    let stats = s.get(&b, &format!("/v1/users/{}/stats", b.id)).await;
    let groups = stats["groups"].as_array().unwrap();
    assert_eq!(
        groups[0]["fields"][0]["value"], 0,
        "the statistics of matches of two teams are untouched"
    );
    let coop = groups.iter().find(|g| g["key"] == "coop").expect("a coop group");
    assert_eq!(
        (coop["fields"][0]["value"].as_i64(), coop["fields"][1]["value"].as_i64()),
        (Some(1), Some(1))
    );
    // Badges that count matches count the ones that can be won.
    let badges = s.get(&b, &format!("/v1/users/{}/badges", b.id)).await;
    assert_eq!(badges["items"], json!([]), "a cooperative match earned a badge");
    // The room opens again.
    let room = s.get(&a, "/v1/rooms/current").await;
    assert_eq!(room["room"]["state"], "open");
    assert_eq!(room["room"]["options"]["format"], "coop");
    assert_eq!(room["room"]["players"], json!({"min": 2, "max": 4}));
    s.running.stop();
}

#[tokio::test]
async fn a_dissenting_record_voids_or_loses_to_the_majority() {
    let s = start(COOP).await;
    let (a, b, c) = (
        s.player("ana", true).await,
        s.player("bob", true).await,
        s.player("cleo", true).await,
    );
    // Two players who tell two stories: void.
    let mid = s.room_match(&[&a, &b], json!({"format": "coop"})).await;
    for p in [&a, &b] {
        s.in_match(p, &mid).await;
    }
    let file = s.record(&a, &mid, "failed", 2).await;
    s.upload(&a, &mid, file).await;
    let lie = s.record(&b, &mid, "cleared", 2).await;
    s.upload(&b, &mid, lie).await;
    let done = s.match_of(&a, &mid).await;
    assert_eq!(
        (done["state"].as_str(), done["outcome"]["decision"].as_str()),
        (Some("void"), Some("disagreement"))
    );
    assert!(done["outcome"].get("coop").is_none() && done["outcome"]["winner"].is_null());
    // Three players, one of whom raised a wave's delivery: the two others' record is the result (the policy decides
    // by majority).
    for p in [&a, &b] {
        let rid = s.get(p, "/v1/rooms/current").await["room"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        s.post(p, &format!("/v1/rooms/{rid}/leave"), json!({})).await;
    }
    let mid = s.room_match(&[&a, &b, &c], json!({"format": "coop"})).await;
    for p in [&a, &b, &c] {
        s.in_match(p, &mid).await;
    }
    for p in [&a, &b] {
        let file = s.record(p, &mid, "failed", 2).await;
        s.upload(p, &mid, file).await;
    }
    let mut lie = s.record(&c, &mid, "failed", 2).await;
    lie["waves"][1]["delivered"] = json!(99);
    let v = s.upload(&c, &mid, lie).await;
    assert_eq!(v["report"]["verdict"], "dissent", "{v}");
    let done = s.match_of(&a, &mid).await;
    assert_eq!(
        (done["state"].as_str(), done["outcome"]["decision"].as_str()),
        (Some("completed"), Some("majority"))
    );
    assert_eq!(done["outcome"]["coop"]["waves"][1]["delivered"], 14);
    assert_eq!(done["outcome"]["coop"]["cleared"], false);
    s.running.stop();
}

#[tokio::test]
async fn a_host_that_left_leaves_no_record_and_nobody_loses() {
    let s = start(COOP).await;
    let (a, b) = (s.player("ana", true).await, s.player("bob", true).await);
    for p in [&a, &b] {
        let (st, v) = s.post(p, "/v1/queues/crew/tickets", json!({})).await;
        assert_eq!(st, 201, "{v}");
    }
    // Two of at most four: the match waits for more players until the oldest search waited `shrink_after_s`.
    s.clock(30).await;
    assert!(s.current(&a).await.is_null());
    s.clock(31).await;
    let m = s.current(&a).await;
    assert_eq!(m["state"], "pending_accept", "{m}");
    let mid = m["id"].as_str().unwrap().to_string();
    for p in [&a, &b] {
        let (st, v) = s.post(p, &format!("/v1/matches/{mid}/accept"), json!({})).await;
        assert_eq!(st, 200, "{v}");
    }
    let m = s.match_of(&a, &mid).await;
    assert_eq!(m["rules"]["teams"], json!([2, 0]));
    assert_eq!(m["game"]["rules"], "mode=crew,players=2,hazard=100");
    let (host, guest) = if m["you"]["role"] == "host" { (&a, &b) } else { (&b, &a) };
    for p in [&a, &b] {
        s.in_match(p, &mid).await;
    }
    // The host left the match from the game's menu, in play: under a policy whose `leave` is a forfeit a match of
    // two teams would be lost; here nobody can win.
    let m = s.match_of(host, &mid).await;
    let left = json!({"version": 2, "match_id": m["game"]["match_id"], "error": "left-by-player", "in_play": true});
    s.upload(host, &mid, left).await;
    // The match is not decided on the departure alone: the others' games may still record it.
    s.clock(200).await;
    assert_eq!(s.match_of(guest, &mid).await["state"], "running");
    s.error(guest, &mid, "connection-lost").await;
    let done = s.match_of(guest, &mid).await;
    let o = &done["outcome"];
    assert_eq!(
        (done["state"].as_str(), o["decision"].as_str()),
        (Some("void"), Some("aborted"))
    );
    assert!(o["winner"].is_null() && o.get("forfeit").is_none() && o.get("coop").is_none());
    assert_eq!(s.history(guest).await["items"][0]["result"], "none");
    // The one who stayed is free and not penalized; the one who left a queue match has the offense `left`, as in
    // any queue match.
    assert!(!s.cooldown(guest).await);
    let offences = |v: &Value| v.to_string().matches("\"kind\":\"left\"").count();
    assert_eq!(offences(&s.get(guest, "/v1/me/export").await), 0);
    assert_eq!(offences(&s.get(host, "/v1/me/export").await), 1);
    s.running.stop();
}

#[tokio::test]
async fn a_guest_that_vanished_does_not_undo_the_record_of_those_who_stayed() {
    let s = start(COOP).await;
    let (a, b, c) = (
        s.player("ana", true).await,
        s.player("bob", true).await,
        s.player("cleo", true).await,
    );
    // Its launcher reports the failure.
    let mid = s.room_match(&[&a, &b], json!({"format": "coop"})).await;
    for p in [&a, &b] {
        s.in_match(p, &mid).await;
    }
    s.error(&b, &mid, "launcher-crashed").await;
    assert_eq!(s.match_of(&a, &mid).await["state"], "running");
    let file = s.record(&a, &mid, "failed", 1).await;
    s.upload(&a, &mid, file).await;
    let done = s.match_of(&a, &mid).await;
    let o = &done["outcome"];
    assert_eq!(
        (done["state"].as_str(), o["decision"].as_str()),
        (Some("completed"), Some("single")),
        "{done}"
    );
    assert_eq!(o["coop"]["cleared"], false);
    assert_eq!(o["players"][1]["verdict"], "error");
    // The one who vanished is in the record like the others, and has the team's result.
    assert_eq!(s.history(&b).await["items"][0]["coop"]["waves_reached"], 1);
    // It vanished with its launcher: nothing comes; its silence consents once the result deadline passes.
    for p in [&a, &b] {
        let rid = s.get(p, "/v1/rooms/current").await["room"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        s.post(p, &format!("/v1/rooms/{rid}/leave"), json!({})).await;
    }
    let mid = s.room_match(&[&a, &b, &c], json!({"format": "coop"})).await;
    for p in [&a, &b, &c] {
        s.in_match(p, &mid).await;
    }
    for p in [&a, &b] {
        let file = s.record(p, &mid, "cleared", 3).await;
        s.upload(p, &mid, file).await;
    }
    assert_eq!(s.match_of(&c, &mid).await["state"], "running");
    s.clock(121).await;
    let done = s.match_of(&c, &mid).await;
    assert_eq!(
        (done["state"].as_str(), done["outcome"]["decision"].as_str()),
        (Some("completed"), Some("agreed"))
    );
    assert_eq!(done["outcome"]["players"][2]["verdict"], "silent");
    // A failure that says the match never began for a player contradicts a record that lists it.
    for p in [&a, &b, &c] {
        let rid = s.get(p, "/v1/rooms/current").await["room"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        s.post(p, &format!("/v1/rooms/{rid}/leave"), json!({})).await;
    }
    let mid = s.room_match(&[&a, &b], json!({"format": "coop"})).await;
    s.in_match(&a, &mid).await;
    s.error(&b, &mid, "room-not-found").await;
    let file = s.record(&a, &mid, "failed", 1).await;
    s.upload(&a, &mid, file).await;
    assert_eq!(s.match_of(&a, &mid).await["outcome"]["decision"], "disagreement");
    s.running.stop();
}

#[tokio::test]
async fn a_launcher_that_does_not_declare_it_is_never_seated_nor_penalized() {
    let s = start(COOP).await;
    let (new, old) = (s.player("ana", true).await, s.player("bob", false).await);
    let named = |v: &Value, id: &str| {
        v["error"]["details"]["players"].as_array().is_some_and(|p| {
            p.iter()
                .any(|x| x["user_id"] == id && x["missing"] == json!(["launcher:coop"]))
        })
    };
    // Rooms: at creation, at join, and again at the start.
    let (st, v) = s.post(&old, "/v1/rooms", json!({"options": {"format": "coop"}})).await;
    assert_eq!(
        (st, v["error"]["code"].as_str()),
        (409, Some("incompatible_game")),
        "{v}"
    );
    assert!(named(&v, &old.id), "{v}");
    assert!(v["error"]["text"]["en"].is_string());
    let (st, room) = s.post(&new, "/v1/rooms", json!({"options": {"format": "coop"}})).await;
    assert_eq!(st, 201, "{room}");
    assert_eq!(
        room["options"],
        json!({"format": "coop", "teams": [4, 0], "mode": "crew", "stage": null, "difficulty": 100})
    );
    let rid = room["id"].as_str().unwrap();
    let (st, v) = s.post(&old, "/v1/rooms/join", json!({"code": room["code"]})).await;
    assert_eq!(
        (st, v["error"]["code"].as_str()),
        (409, Some("incompatible_game")),
        "{v}"
    );
    assert!(named(&v, &old.id), "{v}");
    // A launcher that stopped declaring it after it joined is caught at the start.
    s.declare(&old, true).await;
    let (st, v) = s.post(&old, "/v1/rooms/join", json!({"code": room["code"]})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["members"][1]["team"], "alpha");
    s.post(&old, &format!("/v1/rooms/{rid}/ready"), json!({"ready": true}))
        .await;
    s.declare(&old, false).await;
    let (st, v) = s.post(&new, &format!("/v1/rooms/{rid}/start"), json!({})).await;
    assert_eq!(
        (st, v["error"]["code"].as_str()),
        (409, Some("incompatible_game")),
        "{v}"
    );
    assert!(named(&v, &old.id), "{v}");
    assert!(s.current(&old).await.is_null());
    // One team, no stands, no other format, nothing of a room of two teams.
    let member = format!("/v1/rooms/{rid}/members/{}", new.id);
    for (team, code) in [("bravo", "team_full"), ("spectator", "spectators_closed")] {
        let (st, v) = s
            .call("PUT", &member, Some(&new.token), Some(json!({"team": team})))
            .await;
        assert_eq!((st, v["error"]["code"].as_str()), (409, Some(code)), "{v}");
    }
    for bad in [
        json!({"format": "versus"}),
        json!({"teams": [2, 2]}),
        json!({"draft": null}),
        json!({"mode": "turf"}),
        json!({"difficulty": 75}),
        json!({"stage": "Elsewhere"}),
    ] {
        let (st, v) = s
            .call(
                "PATCH",
                &format!("/v1/rooms/{rid}"),
                Some(&new.token),
                Some(json!({"options": bad})),
            )
            .await;
        assert_eq!(st, 422, "{bad}: {v}");
    }
    let echo =
        json!({"options": {"format": "coop", "teams": [4, 0], "mode": "crew", "stage": "Site1", "difficulty": null}});
    let (st, v) = s
        .call("PATCH", &format!("/v1/rooms/{rid}"), Some(&new.token), Some(echo))
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(
        (v["options"]["stage"].as_str(), v["options"]["difficulty"].is_null()),
        (Some("Site1"), true)
    );
    // A mode of a cooperative match is not offered to a room of two teams.
    s.post(&old, &format!("/v1/rooms/{rid}/leave"), json!({})).await;
    let (st, v) = s.post(&old, "/v1/rooms", json!({"options": {"mode": "crew"}})).await;
    assert_eq!(st, 422, "{v}");
    // Queues: the requirement, the refusal, and a search that a new declaration made stale.
    let q = s.get(&old, "/v1/queues/crew").await;
    let req = q["requirements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "coop")
        .unwrap();
    assert_eq!(
        (req["met"].as_bool(), q["eligible"].as_bool()),
        (Some(false), Some(false))
    );
    let (st, v) = s.post(&old, "/v1/queues/crew/tickets", json!({})).await;
    assert_eq!((st, v["error"]["code"].as_str()), (403, Some("not_eligible")), "{v}");
    assert_eq!(v["error"]["details"]["requirements"][0]["id"], "coop");
    s.post(&new, &format!("/v1/rooms/{rid}/leave"), json!({})).await;
    s.declare(&old, true).await;
    for p in [&new, &old] {
        let (st, v) = s.post(p, "/v1/queues/crew/tickets", json!({})).await;
        assert_eq!(st, 201, "{v}");
    }
    s.declare(&old, false).await;
    s.clock(61).await;
    assert!(s.current(&old).await.is_null() && s.current(&new).await.is_null());
    assert!(s.get(&old, "/v1/tickets/current").await["ticket"].is_null());
    assert!(!s.get(&new, "/v1/tickets/current").await["ticket"].is_null());
    assert!(
        !s.cooldown(&old).await,
        "a launcher that cannot play it is refused, never penalized"
    );
    // The queue of two teams takes both, as ever.
    assert_eq!(s.get(&old, "/v1/queues/duel").await["eligible"], true);
    s.running.stop();
}

#[tokio::test]
async fn a_refusal_names_each_player_and_what_it_lacks() {
    let s = start(COOP).await;
    let (a, b, c, d) = (
        s.player("ana", true).await,
        s.player("bob", true).await,
        s.player("cleo", true).await,
        s.player("dee", true).await,
    );
    let declare = |modes: Value, stages: Value, select: bool| {
        json!({"contract": {"id": "lan-auto-match", "version": 1},
               "contracts": [{"id": "lan-auto-match", "versions": [1, 2]}],
               "modes": modes, "stages": stages, "can_select_stage": select, "launcher": {"coop": [1]}})
    };
    let missing = |v: &Value, p: &P| {
        v["error"]["details"]["players"]
            .as_array()
            .and_then(|l| l.iter().find(|x| x["user_id"] == p.id.as_str()))
            .map(|x| x["missing"].clone())
            .unwrap_or(Value::Null)
    };
    // A game without the mode is told so when it creates or joins the room.
    s.call(
        "PUT",
        "/v1/me/game",
        Some(&b.token),
        Some(declare(json!(["turf"]), json!([]), true)),
    )
    .await;
    let (st, v) = s.post(&b, "/v1/rooms", json!({"options": {"format": "coop"}})).await;
    assert_eq!(
        (st, v["error"]["code"].as_str()),
        (409, Some("incompatible_game")),
        "{v}"
    );
    assert_eq!(missing(&v, &b), json!(["mode:crew"]));
    // The text blames neither the launcher nor the game.
    assert_eq!(
        v["error"]["text"]["en"],
        "A player's launcher or game cannot play this cooperative match."
    );
    let (st, room) = s
        .post(
            &a,
            "/v1/rooms",
            json!({"options": {"format": "coop", "stage": "Site2"}}),
        )
        .await;
    assert_eq!(st, 201, "{room}");
    let rid = room["id"].as_str().unwrap();
    let (st, v) = s.post(&b, "/v1/rooms/join", json!({"code": room["code"]})).await;
    assert_eq!((st, missing(&v, &b)), (409, json!(["mode:crew"])), "{v}");
    // The stage is the start's business (the owner may still change it): every member who cannot play it is named.
    s.call(
        "PUT",
        "/v1/me/game",
        Some(&c.token),
        Some(declare(json!(["crew"]), json!(["Site1"]), true)),
    )
    .await;
    s.call(
        "PUT",
        "/v1/me/game",
        Some(&d.token),
        Some(declare(json!(["crew"]), json!(null), false)),
    )
    .await;
    for p in [&c, &d] {
        let (st, v) = s.post(p, "/v1/rooms/join", json!({"code": room["code"]})).await;
        assert_eq!(st, 200, "{v}");
        s.post(p, &format!("/v1/rooms/{rid}/ready"), json!({"ready": true}))
            .await;
    }
    let (st, v) = s.post(&a, &format!("/v1/rooms/{rid}/start"), json!({})).await;
    assert_eq!(
        (st, v["error"]["code"].as_str()),
        (409, Some("incompatible_game")),
        "{v}"
    );
    assert_eq!(missing(&v, &c), json!(["stage:Site2"]));
    assert_eq!(missing(&v, &d), json!(["rule_key:stage"]));
    assert!(missing(&v, &a).is_null());
    // With the game's draw, everyone plays.
    let patch = json!({"options": {"stage": null}});
    let (st, v) = s
        .call("PATCH", &format!("/v1/rooms/{rid}"), Some(&a.token), Some(patch))
        .await;
    assert_eq!(st, 200, "{v}");
    for p in [&c, &d] {
        s.post(p, &format!("/v1/rooms/{rid}/ready"), json!({"ready": true}))
            .await;
    }
    let (st, m) = s.post(&a, &format!("/v1/rooms/{rid}/start"), json!({})).await;
    assert_eq!(st, 201, "{m}");
    assert_eq!(m["game"]["rules"], "mode=crew,players=3,hazard=100");
    // A room of two teams names the player and the item too (the message is the one of before).
    let (e, f) = (s.player("eve", false).await, s.player("finn", false).await);
    s.call(
        "PUT",
        "/v1/me/game",
        Some(&f.token),
        Some(declare(json!(["other"]), json!([]), true)),
    )
    .await;
    let (st, room) = s.post(&e, "/v1/rooms", json!({"options": {"teams": [1, 1]}})).await;
    assert_eq!(st, 201, "{room}");
    let rid = room["id"].as_str().unwrap();
    s.post(&f, "/v1/rooms/join", json!({"code": room["code"]})).await;
    s.post(&f, &format!("/v1/rooms/{rid}/ready"), json!({"ready": true}))
        .await;
    let (st, v) = s.post(&e, &format!("/v1/rooms/{rid}/start"), json!({})).await;
    assert_eq!(
        (st, v["error"]["code"].as_str()),
        (409, Some("incompatible_game")),
        "{v}"
    );
    assert_eq!(v["error"]["message"], "finn's game cannot run these rules");
    assert_eq!(missing(&v, &f), json!(["mode:turf"]));
    s.running.stop();
}

#[tokio::test]
async fn a_cooperative_queue_fills_one_team_and_starts_full_at_once() {
    let s = start(COOP).await;
    let mut players = Vec::new();
    for name in ["ana", "bob", "cleo", "dee", "eve"] {
        players.push(s.player(name, true).await);
    }
    for p in &players {
        let (st, v) = s.post(p, "/v1/queues/crew/tickets", json!({})).await;
        assert_eq!(st, 201, "{v}");
        s.clock(1).await;
    }
    // Four are a full team: the match is found at once, with the four oldest searches; the fifth waits alone.
    let m = s.current(&players[0]).await;
    assert_eq!(m["state"], "pending_accept", "{m}");
    assert_eq!(m["rules"]["teams"], json!([4, 0]));
    assert_eq!(m["participants"].as_array().unwrap().len(), 4);
    assert!(
        m["participants"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["team"] == "alpha")
    );
    assert!(s.current(&players[4]).await.is_null());
    assert_eq!(
        s.get(&players[4], "/v1/tickets/current").await["ticket"]["state"],
        "searching"
    );
    s.running.stop();
}

#[test]
fn the_configuration_refuses_what_a_cooperative_match_cannot_have() {
    assert_eq!(errors(""), Vec::<String>::new());
    assert_eq!(errors(COOP), Vec::<String>::new());
    let queue = |extra: &str| {
        format!(
            "[[queues]]\nid = \"crew\"\nname = {{ en = \"Crew\" }}\nformat = \"coop\"\npool = [{{ mode = \"crew\" }}]\n\
             result_policy = \"standard\"\n{extra}\n"
        )
    };
    let refused = |extra: &str, needle: &str| {
        let e = errors(extra);
        assert!(e.iter().any(|m| m.contains(needle)), "{needle}: {e:?}");
    };
    // The defaults are a queue of 2 to 4.
    assert_eq!(errors(&queue("")), Vec::<String>::new());
    refused(&queue("rated = true\nladder = \"duel\""), "cannot have `rated = true`");
    refused(&queue("ladder = \"duel\""), "cannot have a `ladder`");
    refused(&queue("balance_ladder = \"duel\""), "cannot have a `ladder`");
    refused(&queue("draft = \"veto\""), "cannot have a `draft`");
    refused(
        &queue("spectators = { seats = 1, who = \"anyone\" }"),
        "cannot have `spectators`",
    );
    refused(
        &queue("loadout = { all = { weapon = { fixed = \"w\" } } }"),
        "cannot have a `loadout`",
    );
    refused(&queue("teams = [2, 2]"), "cannot have `teams` or `min_teams`");
    refused(&queue("min_teams = [1, 1]"), "cannot have `teams` or `min_teams`");
    refused(&queue("players = [1, 4]"), "queues.crew.players");
    refused(&queue("players = [2, 5]"), "queues.crew.players");
    refused(&queue("players = [3, 2]"), "queues.crew.players");
    refused(&queue("party_max = 5"), "party_max <= the most players");
    refused(&queue("difficulty = 0"), "queues.crew.difficulty");
    refused(&queue("difficulty = 1001"), "queues.crew.difficulty");
    let versus = |extra: &str| {
        format!(
            "[[queues]]\nid = \"four\"\nname = {{ en = \"Four\" }}\npool = [{{ mode = \"turf\" }}]\n\
             result_policy = \"standard\"\n{extra}\n"
        )
    };
    refused(&versus(""), "queues.four.teams: missing");
    refused(&versus("teams = [2, 2]\nformat = \"solo\""), "queues.four.format");
    refused(
        &versus("teams = [2, 2]\nplayers = [2, 4]"),
        "are for a cooperative queue",
    );
    refused(
        &versus("teams = [2, 2]\ndifficulty = 100"),
        "are for a cooperative queue",
    );
    assert_eq!(
        errors(&versus("teams = [2, 2]\nformat = \"versus\"")),
        Vec::<String>::new()
    );
    // A mode is played one way.
    refused(
        &format!("{}{}", queue(""), versus("teams = [2, 2]")).replace("mode = \"turf\"", "mode = \"crew\""),
        "queues.four: mode `crew` is a cooperative mode",
    );
    refused(
        "[rooms.coop]\nmodes = [\"turf\"]",
        "rooms.modes: mode `turf` is a cooperative mode",
    );
    refused(
        &format!(
            "{}[[activities]]\nid = \"cup\"\nkind = \"tournament\"\ntitle = {{ en = \"Cup\" }}\nsize = 2\n\
             mode = \"crew\"\nresult_policy = \"standard\"\n",
            queue("")
        ),
        "activities.cup: mode `crew` is a cooperative mode",
    );
    refused("[rooms.coop]\nmodes = []", "rooms.coop.modes");
    refused(
        "[rooms.coop]\nmodes = [\"crew\"]\nplayers = [2, 8]",
        "rooms.coop.players",
    );
    refused(
        "[rooms.coop]\nmodes = [\"crew\"]\ndifficulties = [0]",
        "rooms.coop.difficulties",
    );
    refused(
        "[rooms.coop]\nmodes = [\"crew\"]\ndifficulties = [50]\ndefault_difficulty = 100",
        "rooms.coop.default_difficulty",
    );
    refused(
        "[rooms.coop]\nmodes = [\"crew\"]\nresult_policy = \"nope\"",
        "rooms.coop.result_policy",
    );
    // An unknown key is still refused when the file is read.
    refused(
        "[rooms.coop]\nmodes = [\"crew\"]\nteams = [2, 2]",
        "unknown field `teams`",
    );
}
