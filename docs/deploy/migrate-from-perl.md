# Migrating from the Perl server

`ovms-server-x import-perl` copies users, vehicles, API tokens, push registrations, the last stored vehicle records and (if you ask) history from an existing Perl OVMS server (v3) database into this server's database. It is a one-shot command with no web page. It only reads the Perl database and never writes to it.

## What you need

- The Perl server's MariaDB/MySQL database (`ovms_server`), reachable from this host, with TLS on.
- A database account that can only `SELECT` on it. Make one for this job. The command only runs `SELECT`, but a read-only account keeps it that way.
- This server installed and configured ([install.md](install.md)), with `[core_db]`, `[auth] data_key_file` and `[server] data_dir` set as for normal runs. The command reads them from `--config`. It adds no new keys.
- For `--history`: `[history] backend` set to `sqlite` or `mysql`. With `backend = "none"` the command refuses (exit 2) and writes nothing.

## Steps

1. **Stop this server.** The command opens the database directly. A running server would not see the new rows. The command does not check that the server is stopped.

   ```sh
   sudo systemctl stop ovms-server-x
   ```

2. **Put the Perl database password in a file** that only the service user can read. Do not put it on the command line. A `--from` URL with a password is refused.

   ```sh
   sudo install -m 0600 -o ovms-server-x -g ovms-server-x /dev/null /etc/ovms-server-x/perl-db.pass
   sudo -u ovms-server-x sh -c 'cat > /etc/ovms-server-x/perl-db.pass'   # type the password, then Ctrl-D
   ```

3. **Do a dry run first.** It reads both databases, writes nothing and prints the same counts.

   ```sh
   sudo -u ovms-server-x ovms-server-x import-perl \
     --config /etc/ovms-server-x/ovms-server-x.toml \
     --from mysql://ovms_ro@perl-db.example.org:3306/ovms_server \
     --password-file /etc/ovms-server-x/perl-db.pass \
     --dry-run
   ```

   The connection uses TLS with `ssl-mode=REQUIRED`. You may ask for a stronger mode in the URL (for example `?ssl-mode=VERIFY_IDENTITY`). A weaker mode is refused.

4. **Read the report** (see below). Fix what you can in the Perl database, and run the dry run again.

5. **Run it for real**: the same command without `--dry-run`. Add `--history` if you want the history rows too.

6. **Start the server** (`sudo systemctl start ovms-server-x`) and check. Sign in as an imported user. Open a vehicle.

7. **Remove the password file**: `sudo rm /etc/ovms-server-x/perl-db.pass`.

## Safe to repeat

The command is idempotent. A second run imports nothing and changes nothing. A row that already exists is kept and never overwritten, even if its values differ. Each row is written on its own, so if a run is interrupted, run it again and it finishes the job.

One bad row never stops the run. The report lists it and the rest goes on.

## What is imported

| Perl table | Becomes | Notes |
| :-- | :-- | :-- |
| `ovms_owners` | users | Deleted owners are skipped. A disabled owner (`status=0`) becomes a disabled user. Nobody becomes an admin. |
| `ovms_cars` | vehicles | Only `v_type` `CAR`, not deleted. The car password is stored encrypted. `v_ptoken` (paranoid token) and `telephone` come with it. A telephone that is longer than 32 characters or has characters other than digits, spaces and `+ - ( )` is left out and reported as `phone_invalid`. |
| `ovms_carmessages` | last known state of each car | The last record of each type and its time, so a car that sleeps through the cut-over still shows its last state. Rows with `m_valid=0` are skipped. |
| `ovms_apitokens` | API keys | Only a hash is stored. The permissions are mapped. |
| `ovms_notifies` | push registrations | Needs the vehicle. Inactive rows are skipped. The dates are kept, so a phone that has not opened its car for 90 days gets a reminder soon after the first start. On a trial server set `[limits] push_reminder_days = 0` and `push_remove_days = 0` first (SPEC 33.13). |
| `ovms_historicalmessages` | history | Rows are imported **only with `--history`** (or `--history-only`). A full run without it still reads the table once, for the oldest timestamp of each vehicle (a `GROUP BY`; it counts in the downtime). A row older than its vehicle's `created_at` is skipped as `before_vehicle` (`skipped_before_vehicle`). Rows already expired are skipped. `--history-only` also skips the traffic counters of the current UTC day (`skipped_utilisation`), which the running server writes itself. The history limits in [config.md](config.md) apply. |

**Names.** Every name that Drupal 7 accepts is imported as it is: spaces, `@`, `+`, `'` and non-ASCII letters included. A vehicle id that Perl let through but that no module or app could use (a space, a comma, `/`, `+`, `#` or a control character, or a single `*`) is skipped as `invalid_vehicle_id`. To list them before you start, run in the Perl database: `SELECT vehicleid FROM ovms_cars WHERE deleted=0 AND v_type='CAR' AND (vehicleid REGEXP '[[:space:],/+#]' OR vehicleid = '*');` and rename those cars. In MQTT topics a `+` in a user name is written `%2B`, and in a v1 URL query a literal plus sign is `%2B`.

**Vehicle ids with stray spaces.** The live Perl database stored a few vehicle ids with leading or trailing whitespace (for example `ABC123 `). MariaDB compares text ignoring that padding, so Perl matched the module's real id (`ABC123`) to such a row. The import does the same: a vehicle id that fails the id rule only because of leading or trailing whitespace is imported under the trimmed id and reported as `vehicle_id_trimmed`, with the old id quoted and the new id; its push registrations, records and stored state (and, with `--history`, its history rows) follow it, because those rows are matched the way Perl compared the ids. A trimmed id that another Perl vehicle already uses is skipped and reported as `vehicle_id_collision`, naming both ids. An id the rule refuses for any other reason is still skipped as `invalid_vehicle_id`.

**Logins.** Imported users sign in with their Perl passwords. The old `$S$` hash is replaced by a new hash at the first successful login.

**Modules.** Vehicles keep their Perl vehicle passwords, at any length, so no module needs new settings. You can regenerate a password later in the **Vehicle** tab.

## What is not imported

- History, unless you give `--history`.
- `ovms_autoprovision`. Auto-provisioning (`AP-C`) was never used and is gone. A module that still sends it is disconnected.
- The vehicle columns `userpass`, `cryptscheme`, `v_server` and `couponcode`.
- Groups. The Perl server kept them in memory only.

## What is gone after the cut-over

- **Drupal.** The Drupal site is retired at the cut-over. Nothing syncs from it. Users and vehicles are made and changed in this server's web UI (every user can register a vehicle there), or by an admin. Run `import-perl` once, with the Perl server stopped, and do not run it again as a bridge. The forum is copied separately, once, by `import-drupal-forum` ([import-drupal-forum.md](import-drupal-forum.md)).
- **Plain-text passwords.** Only Drupal `$S$` hashes are imported. An `AuthDbSimple` install that stored plain text gets users with no password: send each a password reset.
- **`/mqapi` and `/file`.** They are not served. Point modules and apps at this server's MQTT port; a Mosquitto with an `http` auth backend cannot use this server.
- **SMS.** The telephone number is kept as the module's SIM number in the **Vehicle** tab. No SMS is sent or received.

## The report

The command prints, to standard output, one line each for `users`, `vehicles`, `tokens`, `push` and `records` with `created`, `kept` and `skipped`. With `--history` it adds a `history` line with `imported`, `skipped_expired`, `skipped_existing` and `skipped_unknown_vehicle`. Then it lists each skip: the entity, the user name or vehicle id, and a reason. Names are printed escaped. It never prints a password, hash, token or secret. The report is printed also when the run fails.

| Reason | What to do |
| :-- | :-- |
| `deleted` | Nothing. The row is marked deleted in Perl. |
| `invalid_username` | The name is one that Drupal itself refuses (for example an empty name, or one with `/`). Rename the owner in Perl and run again, or add the user by hand. |
| `invalid_vehicle_id` | The id has whitespace, a comma, `/`, `+`, `#`, a control character, or is `*`, so no module or app could use it. Rename the car in Perl and run again. |
| `phone_invalid` | The `telephone` is too long or has other characters. The car is imported with no phone. Set it in the **Vehicle** tab. |
| `server_vehicle` | A Perl server entry, not a car. Nothing to do. |
| `password_empty` | The car has no password. Set one in Perl, or regenerate it here. |
| `owner_skipped` | The row belongs to an owner that was skipped, or not to the kept owner of a duplicate vehicle id. Fix the owner, and run again. |
| `vehicle_id_taken` | Two Perl owners use the same vehicle id. The first (lowest owner id) is kept. The second is skipped. Give the other car a new id. |
| `username_taken` | Another user already has this name here. Rename one of them. |
| `email_taken` | Another user has this address. The user is created with no email. Set it later. |
| `email_invalid` | The address is not valid. The user is created with no email. |
| `token_owner_differs` | The token's owner is not the owner that was kept. Make a new key for the right user. |
| `vehicle_missing` | The vehicle for this row was not imported. Fix the vehicle, and run again. |
| `hash_unsupported` | The Perl password is not a `$S$` hash (or is empty). The user is created with no password: send a password reset. |
| `inactive` | A push registration that was switched off. It is not imported. The app registers again. |
| `invalid_row` | The new database refused the row. The report names the field. Fix the field in Perl, and run again. |
| `permit_unknown` | A `permit` word on the key is not known here (for example Perl's default `none`). It is dropped. Give the key the permissions it needs in the web UI, or delete it. |

Exit code 0 means the run finished, even with skips. Exit 1 is an error (connection, a missing table or column, a store error). Exit 2 is a usage error. The checks run before the first write.

## Checklist

- [ ] Backup of this server's data directory, if it already holds data ([backup.md](backup.md)).
- [ ] This server is stopped.
- [ ] The Perl database account is read-only. The password is in a mode 0600 file, not on the command line.
- [ ] `--dry-run` was clean, or every skip is understood.
- [ ] Real run done. Exit code 0.
- [ ] Server started. An imported user signs in with the Perl password, and the vehicle opens.
- [ ] A module connects with its old password.
- [ ] The password file is removed. Any dump of the Perl database is kept private.
- [ ] If you used `--history`: the History tab shows the old records.
