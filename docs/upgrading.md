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
