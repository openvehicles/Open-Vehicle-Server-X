# Upgrade

An upgrade replaces the binary. The database migrates itself when the new server starts.

## Steps

1. Download the new tarball and check it, as in [install.md](install.md) step 1. Unpack it into a new directory named for the version, not into the `ovms-release` folder of the first install. Read the release notes if there are any.

   ```sh
   mkdir ovms-release-NEW && tar -xzf ovms-server-x-*.tar.gz -C ovms-release-NEW && cd ovms-release-NEW
   ```

   Replace `NEW` with the version, for example `ovms-release-5.0.20261216`. Run the commands below from that directory.
2. **Make a backup first.** Follow [backup.md](backup.md) (online backup, with the key files). Migrations only go forward. The backup is your way back.
3. Keep the old binary, so you can go back:

   ```sh
   sudo cp -p /usr/local/bin/ovms-server-x /usr/local/bin/ovms-server-x.old
   ```

4. Install the new binary. Do not overwrite the config. Compare the new sample with your file for new keys. The output is long, because your file has only the keys you set. Look for keys that are new in the sample:

   ```sh
   sudo install -m 0755 ovms-server-x /usr/local/bin/ovms-server-x.new
   sudo mv /usr/local/bin/ovms-server-x.new /usr/local/bin/ovms-server-x
   ovms-server-x --version
   diff /etc/ovms-server-x/ovms-server-x.toml ovms-server-x.sample.toml | less
   ```

   The `install` and `mv` pair avoids the "text file busy" error that a plain copy over a running program can give.

5. Restart the server. A reload does not load a new binary:

   ```sh
   sudo systemctl restart ovms-server-x
   sudo journalctl -u ovms-server-x -n 30 --no-pager -o cat
   ```

   You should see the new `version ...` line and the `listening` lines. Car modules reconnect on their own.

6. If you also upgraded `packaging/systemd/ovms-server-x.service`, copy it over and run `sudo systemctl daemon-reload`. If you added your own drop-in file (for example for an environment override), keep it. See [systemd.md](systemd.md).

## Migrations

At start, the server applies any database migration it has not applied yet, for the core database and for the history database (if you keep history). It records them in a `_sqlx_migrations` table. The same files run on SQLite and MariaDB. If a migration fails, the server stops with an error in the log and does not start.

There are no down-migrations. The files only move forward.

A new migration is a one-way change. Do not start an older binary on a database that a newer binary migrated, unless the release notes say it is safe.

## Rollback

1. Stop the server: `sudo systemctl stop ovms-server-x`
2. Put the old binary back: `sudo mv /usr/local/bin/ovms-server-x.old /usr/local/bin/ovms-server-x`
3. Restore the backup you took in step 2, including `data.key` and `jwt.key` (see [backup.md](backup.md)). Remove any `-wal` and `-shm` files first.
4. Start the server.

## After the upgrade

- Look at the journal for `WARN` lines you have not seen before.
- Open the web UI and one car.
- Delete the `.old` binary and the old backup when you are happy.
