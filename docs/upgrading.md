# Upgrading a server

How to move a running server to a newer version of this repository, and how to go back. Each release carries notes on
the repository's Releases page: read them first, they say whether the version adds a database migration or changes a
default.

## 1. Back up

Stop nothing yet. Copy, to a place outside the server:

- the database (`server.database`; with SQLite's write-ahead log, copy the `-wal` and `-shm` files with it, or stop
  the service for the copy);
- `server.secret_file` (without it, logins cannot find their accounts);
- every relay secret (`relay.key` files) and the configuration file;
- the two binaries you run, so that going back is a copy.

## 2. Build and install the new programs

```sh
cargo build --release --locked -p kalamar-service -p kalamar-relay
```

The service you run keeps running while this builds. With Docker, build the new image under a new tag.

## 3. Check the configuration

```sh
./target/release/kalamar-service --config /etc/kalamar/kalamar.toml check-config
```

The new binary reads your file and changes nothing. It prints `OK`, with warnings you may accept, or
`configuration error` lines to fix before going on. The configuration refuses unknown keys: a key is never renamed or
removed between versions, and new keys are optional.

## 4. Replace and restart

Stop the service, install the new binaries (and the units of `deploy/systemd/` if the release notes say they
changed), then start the relay and the service. Migrations run when the service starts; `kalamar-service migrate`
runs them alone, the service stopped. Run the service and its admin commands as the account that owns the database,
never as another one: files created by another account stop the service from writing.

The admin commands never migrate: run against a database an older service still serves, they stop and say so.

## 5. Verify

- [ ] `check-config` prints only the warnings you chose to keep
- [ ] the relay's log says `bound=true`, or you meant `--open`
- [ ] `kalamar-service --config ... admin relays` shows each relay answering
- [ ] a match between two players of your server reaches its result
- [ ] on a test instance, `kalamar-testkit conformance --api https://test.example.org/api` says `CONFORMANT`

## 6. Going back

A version that added no migration: stop, put the previous binaries back, start. A version that added one: a
database migrated by a newer version is refused by an older program, with the schema number it found and its own.
Stop the service and restore the backup of step 1 (what happened since is lost), or keep the newer version.

## New in 1.1.16: cooperative matches, if you configure them

**Nothing changes by itself.** A configuration written for an earlier version is read as before and the server
answers as before: no new member in what launchers receive, the same rooms, queues and results. There is no
migration: a cooperative match is stored in the tables every match uses, and the older binary still opens the
database (it shows such a match as one without a winner).

A cooperative match is one team of 2 to 4 players against the game, with no opposing team and no winner. To offer
it:

1. **Install and start the 1.1.16 binary first** (sections 2 to 4). An older binary refuses the new keys (it reports
   an unknown field, and so does its `check-config`).
2. Add a cooperative queue, cooperative rooms, or both, with the game's mode id for it (the id your players'
   launchers list; `deploy/kalamar.example.toml` has both examples, commented):

   ```toml
   [[queues]]
   id = "crew"
   name = { en = "Crew" }
   format = "coop"               # one team against the game
   players = [2, 4]              # fewest and most players of a match
   shrink_after_s = 60           # a match with fewer than the most waits this long for more players
   # difficulty = 100            # the level sent to the game; unset: the game's own
   pool = [{ mode = "<mode id>" }]
   result_policy = "standard"

   [rooms.coop]
   modes = ["<mode id>"]
   players = [2, 4]
   # difficulties = [50, 100, 150]   # levels a room owner may choose; empty: the game's own
   ```

3. `check-config`, then `admin reload` (or a restart). `GET /v1/meta` then lists `coop` in `features`.

What to know:

- **Only launchers that can play it are seated.** A launcher declares that it runs cooperative matches; one that does
  not (every launcher written before this revision) sees the queue with an unmet requirement and cannot search it, is
  refused a cooperative room it tries to join with a code (`incompatible_game`, shown as what its launcher lacks), and
  is never offered one to create. It is not penalized, and your other queues and rooms are unchanged for it.
- **No rating, no ladder, no draft, no stands, no loadout, no series.** `check-config` refuses each of them on a
  cooperative queue and says why; an activity cannot name a cooperative mode, and a mode id is cooperative or not for
  the whole file, never both.
- **Results**: the reports must agree on the outcome (cleared or failed), the waves and the stage, under the queue's
  or the rooms' result policy; a counted match has no winner and no win or loss in a player's history. When a
  player's game vanishes, the record of those who stayed still counts; when the host's does, the match is void. A
  player who leaves a **queue** match by itself gets the offense `left`, as in any queue
  ([leaving.md](protocol/leaving.md#6-cooperative-matches-1116)).
- **Difficulty**: a level from 1 to 1000 that the server passes on. That bound is the server's only: the game decides
  which levels exist, and on one it does not have the host's game stops before the match starts
  (`rules-not-applied`) and the match is void. Configure only levels your players' game offers.
- **Stages**: a stage you name (a pool entry's `stage`, `[rooms.coop] stages`) is checked against what each player's
  launcher declares, like any match's. A launcher that does not list the cooperative stages plays only the matches
  whose stage is left to the game: leave the stage out unless you know your players' launchers list them.
- **Not verified with the real game**: the reference server's cooperative matches were run against the simulated
  game of the test kit only.

To stop offering it, remove the queue and the `[rooms.coop]` section and reload: searches in the removed queue end,
and a cooperative room that is open can no longer start. To go back to an older binary, remove them first.

## New in 1.1.15: one game version, if you ask for it

**Nothing changes by itself.** Without a `[game]` section the service never looks at a player's game version, as
before. There is no migration: the version a launcher declares is kept inside the game declaration the database
already holds, and the older binary still opens the database.

When the game moves to a new version and players of the old one cannot play with the new one, require the new one:

1. **Install and start the 1.1.15 binary first** (sections 2 to 4). An older binary refuses the section (it reports
   an unknown field `game`, and so does its `check-config`): the setting needs the redeployed program, it is not a
   configuration change alone.
2. Add to the configuration, with the version your players' launchers write after `game/` in their build:

   ```toml
   [game]
   version = "12.0.1"
   ```

3. `kalamar-service --config /etc/kalamar/kalamar.toml check-config`, then `kalamar-service --config
   /etc/kalamar/kalamar.toml admin reload` (or a restart). `GET /v1/meta` then shows `"game": {"version": "12.0.1"}`.

What players see from then on:

- A player whose launcher declares another version, or none, cannot create or join a room, start one, search a queue,
  enter an activity or take a place in the stands. Launchers that do not know the setting show the refusal as what
  their game lacks, the text `game_version:12.0.1`; on a queue they see the unmet requirement "Game version 12.0.1
  (yours: 11.3.0)" and cannot search. Players of the required version see no difference.
- A search under way whose player is not of that version ends at the next pass of the matchmaker (it is never paired);
  a match or series already under way goes on.
- Launchers declare their game after each login (the Kalamar launcher also at each new event stream, so the restart
  of the deploy makes every connected one declare again). Until a player's launcher has declared once to the 1.1.15
  binary, the stored declaration has no version, and that player is refused as one who declares none; the next
  declaration clears it, with nothing for the player to do.

To stop requiring it, remove the section and reload. To go back to an older binary, remove the section first.

## Defaults to know in 1.1.13

The first public revision:

- **The relay needs a secret, or `--open`.** `kalamar-relay` refuses to start without `--room-secret-file` (a relay
  bound to your service: `kalamar-relay --new-room-secret /etc/kalamar/relay.key` makes the file, and the service's
  `[[relays]]` entry names the same secret in `secret_file`) or `--open` (a relay anyone may use, for a LAN party).
  With the units of `deploy/systemd/`, systemd hands the root-only file to each program (`LoadCredential`): the relay
  unit has the line, the service takes it from a drop-in
  ([operator-first-steps.md](operator-first-steps.md#4-run-both-programs)).
- **The relay uses every processor.** One worker per processor by default (`--workers`), 1024 sessions per worker and
  a quarter as many rooms (`--max-sessions`, `--max-rooms`; `0` means no cap), a 256 KiB receive buffer
  (`--recv-buffer-kb`). `[embedded_relay] workers` does the same for the relay inside the service.
- **The service asks each bound relay for its load** every 5 seconds (`[relay_load]`), over UDP on the relay's port:
  a full or silent relay gets no new match while another has room, and when every relay is full a room start gets
  `503 relay_capacity` ([relay.md](protocol/relay.md#43-relays-that-announce-their-load-1113)). The service must
  reach each relay's UDP port from its own address.
- **How many players a machine carries**: [operator-first-steps.md](operator-first-steps.md#capacity-of-a-relay).
