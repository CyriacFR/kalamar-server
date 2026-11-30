//! 1.1.16: cooperative matches (`api.md`, "Cooperative matches"): one team of 2 to 4 players against the game, no
//! opposing team, no winner between players.
//!
//! The game writes another record for such a match: an outcome (`cleared` or `failed`), the waves reached with each
//! wave's quota and what was delivered, a difficulty level, and one entry per player. It has no `rule`, no `win_team`,
//! no `winner`, no `teams` and no `battle_frames`. This module reads that record (the cooperative reading of checks V1
//! to V10) and decides the match with the policy's agreement rules (quorum, silence, disagreement), without anything
//! that needs two teams: no forfeit, no winner, no rating.
//!
//! The server names only what decides the match. Every other integer member of a wave or of a player's entry is an
//! **opaque counter**: bounded, kept, compared between reports with a tolerance, never interpreted.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{Value, json};

use crate::decision::{
    Decision, Gap, MID_MATCH_ERRORS, MatchSpec, StatsReport, Verdict, WitnessVerdict, error_of, id_text, int, shown,
    string,
};
use crate::policy::{Abort, Disagreement, Policy, Silence, StatsCheck};
use crate::{Role, contract};

/// The value of `rules.format` of a cooperative match.
pub const FORMAT: &str = "coop";
/// Fewest and most players of a cooperative match.
pub const MIN_PLAYERS: usize = contract::MIN_PLAYERS;
pub const MAX_PLAYERS: usize = 4;
/// The bounds of a difficulty level (the server passes it on; the game says which levels exist).
pub const DIFFICULTY_MIN: i64 = 1;
pub const DIFFICULTY_MAX: i64 = 1000;
/// The engine's rule key that carries the difficulty level (`match-contract-2.md`, section 8) and the record's member
/// of the same name.
pub const DIFFICULTY_KEY: &str = "hazard";
/// Most waves of a record.
pub const MAX_WAVES: usize = 16;
/// The largest value of a counter, and the most counters and lists kept per wave or player.
pub const COUNTER_MAX: i64 = 9_999_999;
pub const MAX_COUNTERS: usize = 24;
/// The most entries of a list of identifiers of a player's entry.
pub const MAX_LIST: usize = 16;
/// The game's own code of a result (of the match, of a wave): kept and compared as part of the record.
pub const RESULT_CODE: &str = "result_code";
/// The integer members of a player's entry that the engine's contract says are identifiers of what the game handed
/// the player (`match-contract-2.md`, section 8), like the lists: kept, never compared as counters.
pub const IDENTIFIERS: &[&str] = &["special"];

/// The game rules string of a cooperative match: `mode=<mode>,players=<n>[,stage=<scene>][,hazard=<level>]`. It has
/// no `teams=` key (the engine refuses one in such a match): there is one team and every member is in it.
pub fn build_rules(players: usize, mode: &str, stage: Option<&str>, difficulty: Option<i64>) -> String {
    let mut r = format!("mode={mode},players={players}");
    if let Some(stage) = stage {
        r.push_str(&format!(",stage={stage}"));
    }
    if let Some(d) = difficulty {
        r.push_str(&format!(",{DIFFICULTY_KEY}={d}"));
    }
    r
}

/// One wave of a cooperative record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Wave {
    /// Its number, from 1.
    pub wave: i64,
    /// What the team had to deliver, and what it delivered.
    pub quota: i64,
    pub delivered: i64,
    /// The game's code of the wave's result, when the file has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_code: Option<i64>,
    /// Every other integer member of the wave, by name (opaque).
    #[serde(flatten)]
    pub counters: BTreeMap<String, i64>,
}

/// One player of a cooperative record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Player {
    pub name: String,
    pub disconnected: bool,
    /// Every integer member of the entry but the identifiers, by name (opaque).
    #[serde(flatten)]
    pub counters: BTreeMap<String, i64>,
    /// The integer identifiers of the entry ([`IDENTIFIERS`]), by name (compared only with `stats: strict`).
    #[serde(flatten)]
    pub ids: BTreeMap<String, i64>,
    /// Every member that is a short list of identifiers, by name (opaque; compared only with `stats: strict`).
    #[serde(flatten)]
    pub lists: BTreeMap<String, Vec<String>>,
}

/// The shared fields of a cooperative result file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Shared {
    pub mode: String,
    pub stage_id: i64,
    pub stage_scene: String,
    /// `cleared` or `failed`.
    pub outcome: String,
    /// The game's code of the match's result, when the file has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_code: Option<i64>,
    /// The difficulty level the match was played at.
    pub difficulty: i64,
    pub waves_reached: i64,
    pub waves: Vec<Wave>,
    pub players: Vec<Player>,
}

/// A validated cooperative record: the shared fields plus the informative ones.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CoopRecord {
    #[serde(flatten)]
    pub shared: Shared,
    /// Informative, not compared.
    pub end_utc: Option<i64>,
    /// Informative, not compared, each game's own: the other members of the session whose game the uploader's heard
    /// when the match began and when its record came (fewer at the end: a member's game went away). 0 to 16.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub members_at_start: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub members_at_end: Option<i64>,
}

impl CoopRecord {
    pub fn player(&self, member_name: &str) -> Option<&Player> {
        self.shared.players.iter().find(|p| p.name == member_name)
    }
    /// The team beat the game.
    pub fn cleared(&self) -> bool {
        self.shared.outcome == "cleared"
    }
}

/// How a terminal report of a cooperative match reads.
#[derive(Debug, Clone, PartialEq)]
pub enum Classified {
    Result(Box<CoopRecord>),
    Error(String),
    Invalid(String),
}

/// Reads a report of a cooperative match for the seat `uploader`. An error report is read as in any match.
pub fn classify(report: &Value, spec: &MatchSpec, uploader: usize) -> Classified {
    match error_of(report) {
        Some(Ok(code)) => return Classified::Error(code),
        Some(Err(why)) => return Classified::Invalid(why),
        None => {}
    }
    match validate(report, spec, uploader) {
        Ok(r) => Classified::Result(Box::new(r)),
        Err(why) => Classified::Invalid(why),
    }
}

/// A member name the server keeps as a counter's: 1 to 32 characters of `a-z 0-9 _`.
fn counter_name(k: &str) -> bool {
    (1..=32).contains(&k.len())
        && k.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// The opaque integer members of `v` but `named`: each 0 to [`COUNTER_MAX`], at most [`MAX_COUNTERS`].
fn counters_of(v: &Value, named: &[&str], what: &str) -> Result<BTreeMap<String, i64>, String> {
    let mut out = BTreeMap::new();
    for (k, x) in v.as_object().into_iter().flatten() {
        if named.contains(&k.as_str()) || !x.is_number() || !counter_name(k) {
            continue;
        }
        let n = x
            .as_i64()
            .filter(|n| (0..=COUNTER_MAX).contains(n))
            .ok_or_else(|| format!("V9: a counter of {what} is not an integer of 0..{COUNTER_MAX}"))?;
        if out.len() >= MAX_COUNTERS {
            return Err(format!("V9: too many counters in {what}"));
        }
        out.insert(k.clone(), n);
    }
    Ok(out)
}

/// The optional member [`RESULT_CODE`] of `v`: a 32-bit integer when present.
fn result_code_of(v: &Value) -> Result<Option<i64>, String> {
    match v.get(RESULT_CODE) {
        None | Some(Value::Null) => Ok(None),
        Some(_) => int(v, RESULT_CODE, i64::from(i32::MIN), i64::from(i32::MAX)).map(Some),
    }
}

/// The cooperative reading of checks V1 to V10 (`api.md`, "Cooperative matches") for the player `uploader`.
pub fn validate(v: &Value, spec: &MatchSpec, uploader: usize) -> Result<CoopRecord, String> {
    let seat = spec.seats.get(uploader).ok_or("unknown uploader")?;
    // V1: a version 2 file of a match that went to its end, written by a game that seated the uploader as a player.
    let outcome = v.get("outcome").and_then(Value::as_str).unwrap_or_default();
    if v.get("version").and_then(Value::as_i64) != Some(2) || !matches!(outcome, "cleared" | "failed") {
        return Err("V1: not a version 2 result of a cooperative match (outcome cleared or failed)".into());
    }
    if v.get("seat").and_then(Value::as_str).is_some_and(|s| s != "player") {
        return Err("V1: the game did not seat this player as a player".into());
    }
    // V10: the host's room did not take the rules.
    if seat.role == Role::Host && v.get("settings_ok").and_then(Value::as_bool) == Some(false) {
        return Err("V10: the host's room did not take the requested settings".into());
    }
    // V2
    if string(v, "match_id")? != spec.game_match_id {
        return Err("V2: match_id is not this match's".into());
    }
    // V3
    if Role::parse(string(v, "role")?) != Some(seat.role) {
        return Err("V3: role is not the uploader's".into());
    }
    // V7: the mode, the stage and the difficulty level are the match's.
    let mode = string(v, "mode")?;
    if mode != spec.mode {
        return Err(format!("V7: mode `{}` is not the match's", shown(mode)));
    }
    let stage_scene = string(v, "stage_scene")?.to_string();
    if stage_scene.chars().count() > 64 {
        return Err("V9: `stage_scene` is longer than 64 characters".into());
    }
    if spec.stage.as_ref().is_some_and(|stage| &stage_scene != stage) {
        return Err("V7: stage is not the match's".into());
    }
    let difficulty = int(v, DIFFICULTY_KEY, 0, DIFFICULTY_MAX)?;
    if spec.difficulty.is_some_and(|d| d != difficulty) {
        return Err("V7: the difficulty level is not the match's".into());
    }
    // V8 and V9 on the record fields.
    let stage_id = int(v, "stage_id", i64::from(i32::MIN), i64::from(i32::MAX))?;
    let waves_reached = int(v, "waves_reached", 1, MAX_WAVES as i64)?;
    let waves_v = v
        .get("waves")
        .and_then(Value::as_array)
        .ok_or("`waves` is not an array")?;
    if waves_v.len() as i64 != waves_reached {
        return Err("V8: `waves` does not hold the waves reached".into());
    }
    let mut waves = Vec::with_capacity(waves_v.len());
    for (k, w) in waves_v.iter().enumerate() {
        let wave = int(w, "wave", 1, MAX_WAVES as i64)?;
        if wave != k as i64 + 1 {
            return Err("V8: the waves are not numbered from 1 in order".into());
        }
        waves.push(Wave {
            wave,
            quota: int(w, "quota", 0, COUNTER_MAX)?,
            delivered: int(w, "delivered", 0, COUNTER_MAX)?,
            result_code: result_code_of(w)?,
            counters: counters_of(w, &["wave", "quota", "delivered", RESULT_CODE], "a wave")?,
        });
    }
    let players_v = v
        .get("players")
        .and_then(Value::as_array)
        .ok_or("`players` is not an array")?;
    // V4
    if players_v.len() != spec.seats.len() {
        return Err("V4: not one player per participant".into());
    }
    let mut players = Vec::with_capacity(players_v.len());
    let mut selfs = Vec::new();
    for p in players_v {
        let name = string(p, "name")?.to_string();
        let mut lists = BTreeMap::new();
        for (k, x) in p.as_object().into_iter().flatten() {
            let Some(a) = x.as_array().filter(|_| counter_name(k)) else {
                continue;
            };
            // A list the server cannot keep (too long, or not of identifiers) is ignored, as any member it does not
            // know: it decides nothing.
            let ids: Option<Vec<String>> = a.iter().map(id_text).collect();
            if let Some(ids) = ids.filter(|ids| ids.len() <= MAX_LIST && lists.len() < MAX_COUNTERS) {
                lists.insert(k.clone(), ids);
            }
        }
        if p.get("self").and_then(Value::as_bool) == Some(true) {
            selfs.push(name.clone());
        }
        players.push(Player {
            name,
            disconnected: p
                .get("disconnected")
                .and_then(Value::as_bool)
                .ok_or("`disconnected` is not a boolean")?,
            counters: counters_of(p, IDENTIFIERS, "a player's entry")?,
            ids: IDENTIFIERS
                .iter()
                .filter(|k| p.get(**k).is_some_and(Value::is_number))
                .map(|k| int(p, k, 0, i64::from(i32::MAX)).map(|n| (k.to_string(), n)))
                .collect::<Result<_, _>>()?,
            lists,
        });
    }
    for s in &spec.seats {
        if players.iter().filter(|p| p.name == s.member_name).count() != 1 {
            return Err(format!(
                "V4: member `{}` is not in the record exactly once",
                s.member_name
            ));
        }
    }
    // V5 does not apply: a cooperative record has no teams.
    // V6
    if selfs.len() != 1 || selfs[0] != seat.member_name {
        return Err("V6: the record's own player is not the uploader".into());
    }
    Ok(CoopRecord {
        shared: Shared {
            mode: mode.to_string(),
            stage_id,
            stage_scene,
            outcome: outcome.to_string(),
            result_code: result_code_of(v)?,
            difficulty,
            waves_reached,
            waves,
            players,
        },
        end_utc: v.get("end_utc").and_then(Value::as_i64),
        members_at_start: members(v, "members_at_start"),
        members_at_end: members(v, "members_at_end"),
    })
}

/// An informative count of session members: kept when it is an integer of 0 to 16, else left out.
fn members(v: &Value, key: &str) -> Option<i64> {
    v.get(key).and_then(Value::as_i64).filter(|n| (0..=16).contains(n))
}

/// What decides a cooperative match: equal in every report that agrees.
#[derive(PartialEq)]
struct Decisive<'a> {
    mode: &'a str,
    stage_id: i64,
    stage_scene: &'a str,
    outcome: &'a str,
    result_code: Option<i64>,
    difficulty: i64,
    waves: Vec<(i64, i64, i64, Option<i64>)>,
    players: Vec<(&'a str, bool)>,
}

fn decisive(r: &CoopRecord) -> Decisive<'_> {
    let s = &r.shared;
    let mut players: Vec<_> = s.players.iter().map(|p| (p.name.as_str(), p.disconnected)).collect();
    players.sort_unstable();
    Decisive {
        mode: &s.mode,
        stage_id: s.stage_id,
        stage_scene: &s.stage_scene,
        outcome: &s.outcome,
        result_code: s.result_code,
        difficulty: s.difficulty,
        waves: s
            .waves
            .iter()
            .map(|w| (w.wave, w.quota, w.delivered, w.result_code))
            .collect(),
        players,
    }
}

/// Whether two valid cooperative records report the same match under `policy`. `stats: strict`: every shared field
/// equal (the players in any order). Otherwise: the mode, the stage, the outcome and the game's code of it, the
/// difficulty level, the waves reached with each wave's quota, delivery and result code, and every player's name and
/// `disconnected` flag. A player's identifiers and lists are compared only with `strict`.
pub fn same_outcome(policy: &Policy, a: &CoopRecord, b: &CoopRecord) -> bool {
    if policy.stats == StatsCheck::Strict {
        let sorted = |r: &CoopRecord| {
            let mut s = r.shared.clone();
            s.players.sort_by(|x, y| x.name.cmp(&y.name));
            s
        };
        return sorted(a) == sorted(b);
    }
    decisive(a) == decisive(b)
}

/// One counter of a record: `(wave, seat, name, value)`.
type Counter = (Option<usize>, Option<usize>, String, i64);

/// The opaque counters of a record, in a fixed order: each wave's, then every participant's in seat order.
fn counters(spec: &MatchSpec, r: &CoopRecord) -> Vec<Counter> {
    let mut out = Vec::new();
    for w in &r.shared.waves {
        for (k, v) in &w.counters {
            out.push((Some(w.wave as usize), None, k.clone(), *v));
        }
    }
    for (i, seat) in spec.seats.iter().enumerate() {
        if let Some(p) = r.player(&seat.member_name) {
            for (k, v) in &p.counters {
                out.push((None, Some(i), k.clone(), *v));
            }
        }
    }
    out
}

/// The counters of `r` by `(wave, seat, name)`.
fn counter_map(spec: &MatchSpec, r: &CoopRecord) -> BTreeMap<(Option<usize>, Option<usize>, String), i64> {
    counters(spec, r)
        .into_iter()
        .map(|(w, s, k, v)| ((w, s, k), v))
        .collect()
}

/// How many counters differ between two records (one that a record lacks differs).
fn distance(spec: &MatchSpec, a: &CoopRecord, b: &CoopRecord) -> usize {
    let (a, b) = (counter_map(spec, a), counter_map(spec, b));
    a.iter().filter(|(k, v)| b.get(*k) != Some(*v)).count() + b.keys().filter(|k| !a.contains_key(*k)).count()
}

/// Whether the gap between `low` and `high` of an opaque counter is flagged: more than 2 and more than 25 % of the
/// larger value.
pub fn beyond_tolerance(low: i64, high: i64) -> bool {
    let gap = high - low;
    gap > 2 && gap * 100 > 25 * high.abs().max(low.abs())
}

/// Picks the record among the candidate's reports `group` (seat, record): the one whose counters differ least from
/// the others', ties going to the host's, then to seat order; and compares the counters ([`StatsReport`]).
fn keep_record(policy: &Policy, spec: &MatchSpec, group: &[(usize, &CoopRecord)]) -> (usize, StatsReport) {
    let k = (0..group.len())
        .min_by_key(|&k| {
            let (seat, r) = group[k];
            let d: usize = group.iter().map(|(_, o)| distance(spec, r, o)).sum();
            (d, spec.seats[seat].role != Role::Host, seat)
        })
        .unwrap_or(0);
    let mut report = StatsReport::none(policy);
    report.record_seat = Some(group[k].0);
    let maps: Vec<_> = group.iter().map(|(_, r)| counter_map(spec, r)).collect();
    let mut keys: Vec<&(Option<usize>, Option<usize>, String)> = maps.iter().flat_map(|m| m.keys()).collect();
    keys.sort();
    keys.dedup();
    for key in keys {
        let values: Vec<i64> = maps.iter().filter_map(|m| m.get(key).copied()).collect();
        let (low, high) = values
            .iter()
            .fold((i64::MAX, i64::MIN), |(l, h), v| (l.min(*v), h.max(*v)));
        if low != high || values.len() != maps.len() {
            report.differ = true;
            if policy.stats == StatsCheck::Flag && beyond_tolerance(low, high) {
                report.flagged = true;
                if report.gaps.len() < crate::decision::MAX_GAPS {
                    report.gaps.push(Gap {
                        field: key.2.clone().into(),
                        team: None,
                        seat: key.1,
                        wave: key.0,
                        values: [json!(low), json!(high)],
                    });
                }
            }
        }
    }
    (k, report)
}

/// Whether the candidate explains the error `code` that participant `i` reported (the error then neither supports nor
/// contradicts it, and `i` is left out of the count): the code is one that happens after the match started, the
/// participant's mirrored status reached `in-match`, and another participant reported the candidate. The game plays
/// on without a member who is gone and still writes its record, in which that member is not marked: nothing in the
/// record is asked for. Nobody gains by it: the match has no winner and changes no rating.
pub fn error_explained(spec: &MatchSpec, agreeing: &[usize], i: usize, code: &str) -> bool {
    MID_MATCH_ERRORS.contains(&code) && spec.seats[i].saw_in_match && agreeing.iter().any(|&j| j != i)
}

/// The result decision of a cooperative match (`api.md`, "Cooperative matches"): steps 1 to 6 of the procedure with
/// the cooperative record, and nothing of steps 3b, 7, 7b and 8. A counted result has no winner and is never rated.
/// `None` when the policy has a value this crate does not know.
pub fn decide(policy: &Policy, spec: &MatchSpec) -> Option<Decision> {
    if !policy.is_known() {
        return None;
    }
    let n = spec.seats.len();
    // Step 1: validation.
    let classified: Vec<Option<Classified>> = spec
        .seats
        .iter()
        .enumerate()
        .map(|(i, s)| s.report.as_ref().map(|r| classify(r, spec, i)))
        .collect();
    let mut verdicts: Vec<Verdict> = classified
        .iter()
        .map(|c| match c {
            None => Verdict::Silent,
            Some(Classified::Error(_)) => Verdict::Error,
            Some(Classified::Invalid(_)) => Verdict::Invalid,
            Some(Classified::Result(_)) => Verdict::Dissent,
        })
        .collect();
    let invalid_reasons: Vec<Option<String>> = classified
        .iter()
        .map(|c| match c {
            Some(Classified::Invalid(why)) => Some(why.clone()),
            _ => None,
        })
        .collect();
    let valid: Vec<(usize, &CoopRecord)> = classified
        .iter()
        .enumerate()
        .filter_map(|(i, c)| match c {
            Some(Classified::Result(r)) => Some((i, r.as_ref())),
            _ => None,
        })
        .collect();
    let errors = classified
        .iter()
        .filter(|c| matches!(c, Some(Classified::Error(_))))
        .count();
    let invalid = invalid_reasons.iter().flatten().count();
    // A cooperative match has no stands; a spectator seated all the same is never a witness of it.
    let witnesses: Vec<WitnessVerdict> = spec
        .witnesses
        .iter()
        .map(|w| match (&w.report, w.launched) {
            (Some(_), _) => WitnessVerdict::Reported,
            (None, true) => WitnessVerdict::Silent,
            (None, false) => WitnessVerdict::Absent,
        })
        .collect();
    let base = Decision {
        counted: false,
        decision: "aborted",
        winner: None,
        rated: false,
        unrated_reason: None,
        record: None,
        verdicts: Vec::new(),
        invalid_reasons,
        support: Vec::new(),
        results: valid.len() + invalid,
        agreeing: 0,
        errors,
        invalid,
        rematch: false,
        witness_reasons: vec![None; witnesses.len()],
        witnesses,
        witnessed: false,
        stats: StatsReport::none(policy),
        forfeit: None,
        coop: None,
    };
    // Step 3: no valid result. A departure is never a forfeit here: there is no other team to win.
    if valid.is_empty() {
        return Some(Decision {
            decision: match (errors, invalid) {
                (0, 0) => "no_reports",
                (0, _) => "invalid_reports",
                _ => "aborted",
            },
            verdicts,
            rematch: policy.abort == Abort::Rematch,
            ..base
        });
    }
    // Step 2: grouping by what decides the match, in order of first appearance.
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (k, (_, rec)) in valid.iter().enumerate() {
        match groups.iter_mut().find(|g| same_outcome(policy, valid[g[0]].1, rec)) {
            Some(g) => g.push(k),
            None => groups.push(vec![k]),
        }
    }
    let void_disagreement = |verdicts: Vec<Verdict>, rematch: bool| Decision {
        decision: "disagreement",
        verdicts,
        rematch,
        ..base.clone()
    };
    // Step 4: the candidate.
    let (cand, mut decision) = if groups.len() == 1 {
        (0, "agreed")
    } else {
        match policy.disagreement {
            Disagreement::Majority => {
                let (best, size) = groups
                    .iter()
                    .enumerate()
                    .map(|(i, g)| (i, g.len()))
                    .max_by_key(|&(i, len)| (len, usize::MAX - i))?;
                if size * 2 > valid.len() {
                    (best, "majority")
                } else {
                    return Some(void_disagreement(verdicts, false));
                }
            }
            Disagreement::Rematch => return Some(void_disagreement(verdicts, true)),
            _ => return Some(void_disagreement(verdicts, false)),
        }
    };
    let group: Vec<(usize, &CoopRecord)> = groups[cand].iter().map(|&k| valid[k]).collect();
    let (kept, stats) = keep_record(policy, spec, &group);
    let record = group[kept].1.clone();
    let agreeing_seats: Vec<usize> = group.iter().map(|(i, _)| *i).collect();
    // Step 5: an error never supports a result; it contradicts the candidate unless the candidate explains it.
    let mut explained = 0;
    for (i, c) in classified.iter().enumerate() {
        if let Some(Classified::Error(code)) = c {
            if !error_explained(spec, &agreeing_seats, i, code) {
                return Some(void_disagreement(
                    verdicts,
                    policy.disagreement == Disagreement::Rematch,
                ));
            }
            explained += 1;
        }
    }
    // Step 6: support and quorum, out of the participants whose error the candidate does not explain.
    let mut support = agreeing_seats.clone();
    if policy.silence == Silence::ConsentAfterPlay {
        for (i, seat) in spec.seats.iter().enumerate() {
            if classified[i].is_none() && seat.saw_in_match {
                support.push(i);
            }
        }
    }
    support.sort_unstable();
    if !policy.quorum.met(support.len(), n - explained)? {
        return Some(Decision {
            decision: "insufficient_reports",
            verdicts,
            ..base
        });
    }
    if groups.len() == 1 && agreeing_seats.len() == 1 {
        decision = "single";
    }
    for &i in &agreeing_seats {
        verdicts[i] = Verdict::Agreed;
    }
    Some(Decision {
        counted: true,
        decision,
        agreeing: agreeing_seats.len(),
        coop: Some(record),
        verdicts,
        support,
        stats,
        ..base
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decision::{Format, Seat};

    fn seat(name: &str, role: Role) -> Seat {
        Seat {
            member_name: name.into(),
            team: crate::Team::Alpha,
            role,
            launched: true,
            saw_in_match: true,
            report: None,
            reported_at: None,
        }
    }

    fn spec(names: &[&str]) -> MatchSpec {
        MatchSpec {
            game_match_id: "M1".into(),
            mode: "crew".into(),
            stage: None,
            format: Format::Coop,
            difficulty: Some(100),
            seats: names
                .iter()
                .enumerate()
                .map(|(i, n)| seat(n, if i == 0 { Role::Host } else { Role::Join }))
                .collect(),
            ..MatchSpec::default()
        }
    }

    /// The file the game of `me` writes for a match of `names` that `outcome` ended in wave `waves`.
    fn file(names: &[&str], me: usize, outcome: &str, waves: usize) -> Value {
        json!({
            "version": 2, "match_id": "M1", "role": if me == 0 { "host" } else { "join" }, "seat": "player",
            "round": 1, "mode": "crew", "outcome": outcome, "result_code": if outcome == "cleared" { 2 } else { 4 },
            "result_name": "x", "stage_id": 7, "stage_scene": "Stage7", "hazard": 100, "end_utc": 1_794_346_807i64,
            "waves_reached": waves,
            "waves": (1..=waves).map(|w| json!({"wave": w, "level": 1, "event": 0, "quota": 10 + w, "delivered": 12,
                                                 "appeared": 30, "result_code": 1, "result_name": "x"})).collect::<Vec<_>>(),
            "players": names.iter().enumerate().map(|(i, n)| json!({
                "name": n, "self": i == me, "score_a": 3 + i, "score_b": 110, "special": 77,
                "disconnected": false, "weapons": [1201, 1302]})).collect::<Vec<_>>(),
            "members_at_start": names.len() - 1, "members_at_end": names.len() - 1,
            "requested": {"mode": "crew", "stage": "random", "hazard": 100}, "settings_ok": true,
        })
    }

    fn with(mut spec: MatchSpec, reports: Vec<Option<Value>>) -> MatchSpec {
        for (s, r) in spec.seats.iter_mut().zip(reports) {
            s.report = r;
        }
        spec
    }

    #[test]
    fn the_rules_string_has_no_teams() {
        assert_eq!(build_rules(3, "crew", None, None), "mode=crew,players=3");
        assert_eq!(
            build_rules(2, "crew", Some("Stage7"), Some(100)),
            "mode=crew,players=2,stage=Stage7,hazard=100"
        );
        let p = contract::parse_rules(&build_rules(4, "crew", None, Some(5))).unwrap();
        assert_eq!((p.players, p.teams.len(), p.mode.as_str()), (4, 0, "crew"));
    }

    #[test]
    fn a_record_is_read_and_its_checks_refuse() {
        let names = ["Ana", "Bob"];
        let s = spec(&names);
        let r = validate(&file(&names, 0, "failed", 1), &s, 0).unwrap();
        assert_eq!(
            (r.shared.outcome.as_str(), r.shared.waves_reached, r.shared.difficulty),
            ("failed", 1, 100)
        );
        assert_eq!((r.shared.waves[0].quota, r.shared.waves[0].delivered), (11, 12));
        assert_eq!(r.shared.waves[0].counters["appeared"], 30);
        // The result codes are named members of the record, not counters; an identifier is no counter either.
        assert_eq!(
            (r.shared.result_code, r.shared.waves[0].result_code),
            (Some(4), Some(1))
        );
        assert!(!r.shared.waves[0].counters.contains_key("result_code"));
        let bob = r.player("Bob").unwrap();
        assert_eq!((bob.ids["special"], bob.counters.contains_key("special")), (77, false));
        assert_eq!((r.members_at_start, r.members_at_end), (Some(1), Some(1)));
        assert_eq!(r.player("Bob").unwrap().counters["score_a"], 4);
        assert_eq!(r.player("Bob").unwrap().lists["weapons"], ["1201", "1302"]);
        let bad = |edit: &dyn Fn(&mut Value), check: &str| {
            let mut f = file(&names, 0, "failed", 1);
            edit(&mut f);
            let why = validate(&f, &s, 0).unwrap_err();
            assert!(why.starts_with(check), "{why}");
        };
        bad(&|f| f["version"] = json!(1), "V1");
        bad(&|f| f["outcome"] = json!("unknown"), "V1");
        bad(&|f| f["outcome"] = json!("completed"), "V1");
        bad(&|f| f["seat"] = json!("spectator"), "V1");
        bad(&|f| f["match_id"] = json!("M2"), "V2");
        bad(&|f| f["role"] = json!("join"), "V3");
        bad(&|f| f["players"].as_array_mut().unwrap().truncate(1), "V4");
        bad(&|f| f["players"][1]["name"] = json!("Zed"), "V4");
        bad(&|f| f["players"][1]["self"] = json!(true), "V6");
        bad(&|f| f["players"][0]["self"] = json!(false), "V6");
        bad(&|f| f["mode"] = json!("turf"), "V7");
        bad(&|f| f["hazard"] = json!(50), "V7");
        bad(&|f| f["waves_reached"] = json!(2), "V8");
        bad(&|f| f["waves"][0]["wave"] = json!(2), "V8");
        bad(&|f| f["players"][0]["score_b"] = json!(-1), "V9");
        bad(&|f| f["waves"][0]["appeared"] = json!(10_000_000), "V9");
        bad(&|f| f["result_code"] = json!("four"), "`result_code`");
        bad(&|f| f["waves"][0]["result_code"] = json!(1i64 << 40), "`result_code`");
        bad(&|f| f["players"][0]["special"] = json!(-1), "`special`");
        bad(&|f| f["settings_ok"] = json!(false), "V10");
        // A list too long to keep, or one that holds no identifiers, is ignored.
        let mut long = file(&names, 0, "failed", 1);
        long["players"][0]["weapons"] = json!(vec![1; 17]);
        long["players"][1]["weapons"] = json!([{"id": 1}]);
        let r = validate(&long, &s, 0).unwrap();
        assert!(r.shared.players.iter().all(|p| p.lists.is_empty()));
        // A guest's file is not held to the host's settings; a fixed stage is the match's.
        let mut g = file(&names, 1, "failed", 1);
        g["settings_ok"] = json!(false);
        assert!(validate(&g, &s, 1).is_ok());
        let mut fixed = s.clone();
        fixed.stage = Some("Other".into());
        assert!(
            validate(&file(&names, 0, "failed", 1), &fixed, 0)
                .unwrap_err()
                .starts_with("V7")
        );
        // Without a difficulty level set by the server, the game's own is accepted.
        let mut free = s.clone();
        free.difficulty = None;
        assert!(validate(&file(&names, 0, "failed", 1), &free, 0).is_ok());
        // A versus record is not a cooperative one, and the reverse.
        assert!(matches!(
            crate::decision::classify(&file(&names, 0, "failed", 1), &s, 0),
            crate::decision::Classified::Invalid(_)
        ));
    }

    #[test]
    fn agreeing_records_count_without_a_winner() {
        let names = ["Ana", "Bob", "Cy"];
        let s = with(
            spec(&names),
            (0..3).map(|i| Some(file(&names, i, "cleared", 3))).collect(),
        );
        let d = crate::decision::decide(&Policy::standard(), &s).unwrap();
        assert!(d.counted && !d.rated);
        assert_eq!((d.decision, d.winner, d.agreeing), ("agreed", None, 3));
        assert!(d.record.is_none() && d.forfeit.is_none() && d.unrated_reason.is_none());
        let r = d.coop.unwrap();
        assert!(r.cleared());
        assert_eq!(r.shared.waves_reached, 3);
        assert_eq!(d.verdicts, vec![Verdict::Agreed; 3]);
        assert_eq!(d.stats.record_seat, Some(0));
        assert!(!d.stats.differ);
    }

    #[test]
    fn a_dissenting_record_loses_to_the_majority_or_voids() {
        let names = ["Ana", "Bob", "Cy"];
        let mut lie = file(&names, 2, "cleared", 3);
        lie["waves"][2]["delivered"] = json!(99);
        let s = with(
            spec(&names),
            vec![
                Some(file(&names, 0, "cleared", 3)),
                Some(file(&names, 1, "cleared", 3)),
                Some(lie.clone()),
            ],
        );
        let d = decide(&Policy::standard(), &s).unwrap();
        assert_eq!((d.counted, d.decision, d.agreeing), (true, "majority", 2));
        assert_eq!(d.verdicts, [Verdict::Agreed, Verdict::Agreed, Verdict::Dissent]);
        // Two players who disagree on the outcome: nothing counts.
        let names = ["Ana", "Bob"];
        let s = with(
            spec(&names),
            vec![Some(file(&names, 0, "failed", 2)), Some(file(&names, 1, "cleared", 2))],
        );
        let d = decide(&Policy::standard(), &s).unwrap();
        assert_eq!((d.counted, d.decision), (false, "disagreement"));
        assert!(d.coop.is_none() && d.winner.is_none());
    }

    #[test]
    fn counters_are_compared_with_a_tolerance() {
        let names = ["Ana", "Bob"];
        let mut other = file(&names, 1, "failed", 1);
        other["players"][0]["score_b"] = json!(111);
        let s = with(
            spec(&names),
            vec![Some(file(&names, 0, "failed", 1)), Some(other.clone())],
        );
        let d = decide(&Policy::standard(), &s).unwrap();
        assert!(d.counted && d.stats.differ && !d.stats.flagged);
        other["players"][0]["score_b"] = json!(900);
        let s = with(
            spec(&names),
            vec![Some(file(&names, 0, "failed", 1)), Some(other.clone())],
        );
        let d = decide(&Policy::standard(), &s).unwrap();
        assert!(d.counted && d.stats.flagged);
        assert_eq!(d.stats.gaps[0].field, "score_b");
        assert_eq!((d.stats.gaps[0].seat, d.stats.gaps[0].wave), (Some(0), None));
        // Two games that handed out other things: no counter gap, the outcome agrees; `strict` alone compares them.
        let mut ids = file(&names, 1, "failed", 1);
        ids["players"][0]["special"] = json!(9_000);
        ids["players"][1]["weapons"] = json!([5]);
        let s2 = with(
            spec(&names),
            vec![Some(file(&names, 0, "failed", 1)), Some(ids.clone())],
        );
        let d2 = decide(&Policy::standard(), &s2).unwrap();
        assert!(d2.counted && !d2.stats.differ && !d2.stats.flagged, "{:?}", d2.stats);
        // A result code is part of the record: games that disagree on it disagree on the match.
        ids["waves"][0]["result_code"] = json!(3);
        let s3 = with(spec(&names), vec![Some(file(&names, 0, "failed", 1)), Some(ids)]);
        assert_eq!(decide(&Policy::standard(), &s3).unwrap().decision, "disagreement");
        // Files without any result code agree as before.
        let bare = |me: usize| {
            let mut f = file(&names, me, "failed", 1);
            f.as_object_mut().unwrap().remove("result_code");
            f["waves"][0].as_object_mut().unwrap().remove("result_code");
            f["members_at_end"] = json!(99);
            Some(f)
        };
        let d4 = decide(&Policy::standard(), &with(spec(&names), vec![bare(0), bare(1)])).unwrap();
        assert_eq!(
            (d4.decision, d4.coop.as_ref().unwrap().members_at_end),
            ("agreed", None)
        );
        // The host's report is the record kept.
        assert_eq!(d.coop.unwrap().player("Ana").unwrap().counters["score_b"], 110);
        // `strict` compares every shared field.
        let mut strict = Policy::standard();
        strict.stats = StatsCheck::Strict;
        assert_eq!(decide(&strict, &s).unwrap().decision, "disagreement");
    }

    #[test]
    fn the_host_gone_leaves_no_record_and_voids() {
        let names = ["Ana", "Bob", "Cy"];
        let lost = json!({"error": "connection-lost"});
        let s = with(spec(&names), vec![None, Some(lost.clone()), Some(lost)]);
        let d = decide(&Policy::standard(), &s).unwrap();
        assert_eq!((d.counted, d.decision, d.winner), (false, "aborted", None));
        // A departure in play is never a forfeit, whatever the policy says of `leave`.
        let mut p = Policy::standard();
        p.leave = crate::policy::Leave::Forfeit;
        let left = json!({"error": "left-by-player", "in_play": true});
        let mut s = with(spec(&["Ana", "Bob"]), vec![Some(left), None]);
        s.seats[0].reported_at = Some(10);
        let d = crate::decision::decide(&p, &s).unwrap();
        assert_eq!((d.counted, d.decision), (false, "aborted"));
        assert!(d.forfeit.is_none());
    }

    #[test]
    fn a_guest_gone_does_not_void_the_record_of_those_who_stayed() {
        let names = ["Ana", "Bob"];
        // Its launcher reports the failure: explained, left out of the count.
        let s = with(
            spec(&names),
            vec![
                Some(file(&names, 0, "failed", 2)),
                Some(json!({"error": "connection-lost"})),
            ],
        );
        let d = decide(&Policy::standard(), &s).unwrap();
        assert_eq!((d.counted, d.decision), (true, "single"));
        assert_eq!(d.verdicts, [Verdict::Agreed, Verdict::Error]);
        // It vanished without a word after it reached the match: silence consents.
        let s = with(spec(&names), vec![Some(file(&names, 0, "failed", 2)), None]);
        assert!(decide(&Policy::standard(), &s).unwrap().counted);
        // An error that says the match never began for that player contradicts the record.
        let s = with(
            spec(&names),
            vec![
                Some(file(&names, 0, "failed", 2)),
                Some(json!({"error": "room-not-found"})),
            ],
        );
        assert_eq!(decide(&Policy::standard(), &s).unwrap().decision, "disagreement");
        // So does a failure of a player who never reached the match.
        let mut s = with(
            spec(&names),
            vec![
                Some(file(&names, 0, "failed", 2)),
                Some(json!({"error": "connection-lost"})),
            ],
        );
        s.seats[1].saw_in_match = false;
        assert_eq!(decide(&Policy::standard(), &s).unwrap().decision, "disagreement");
    }

    #[test]
    fn no_report_and_invalid_reports_void() {
        let names = ["Ana", "Bob"];
        let d = decide(&Policy::standard(), &spec(&names)).unwrap();
        assert_eq!((d.counted, d.decision), (false, "no_reports"));
        let mut f = file(&names, 0, "failed", 1);
        f["match_id"] = json!("other");
        let d = decide(&Policy::standard(), &with(spec(&names), vec![Some(f), None])).unwrap();
        assert_eq!((d.counted, d.decision), (false, "invalid_reports"));
        assert!(d.invalid_reasons[0].as_deref().unwrap().starts_with("V2"));
    }
}
