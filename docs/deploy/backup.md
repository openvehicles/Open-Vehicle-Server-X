# Backup and restore

## What to back up

| What | Where (with the install in [install.md](install.md)) |
| :-- | :-- |
| Core database (users, vehicles, keys, sessions) | `/var/lib/ovms-server-x/data/ovms.db` (SQLite), or the `ovms` database in MariaDB |
| History database, if `history.backend` is not `none` | `/var/lib/ovms-server-x/data/history.db`, or its MariaDB database |
| **The data key** | `/var/lib/ovms-server-x/data/data.key` (or `auth.data_key_file`) |
| The JWT key | `/var/lib/ovms-server-x/data/jwt.key` (or `auth.jwt_key_file`) |
| Config and TLS files | `/etc/ovms-server-x/` |

Live car data (current metrics, who is online) is not stored, except the last record of each type per vehicle, which is in the core database (the table `vehicle_records`), so apps show the last known car after a restart or a restore. Presence and notifications are never stored. After a restore, cars reconnect and refresh it.

**Back up the key files together with the database.** Vehicle passwords and TOTP secrets are stored encrypted with the data key. A database restored without its `data.key` is useless for those: the server cannot decrypt them. If you lose the data key, the cars' module passwords are lost. You can generate new ones (the **Vehicle** tab, "regenerate") and type them into each module, and users must set up TOTP again. The JWT key signs sign-in tokens. If you lose it, the server makes a new one, and tokens signed with the old one stop working.

Treat the key files like passwords. A backup that holds both the database and `data.key` holds every vehicle password in the clear to anyone who can read it. It also holds `jwt.key`, which signs sign-in tokens: with it, a person can make a token for any user. So a backup is as secret as the server itself.

Every command below makes owner-only files (mode 0600, owned by the service user or root). Keep it that way. Store copies off the host only encrypted (for example restic, or `age` or `gpg` before you upload), and never on a share other people can read.

## SQLite

The database is in WAL mode. Do not copy the `.db` file by hand while the server runs. Use one of these two ways.

### Online backup (no downtime)

Run `sqlite3` as the service user, so the files it touches keep the right owner. This writes into the state directory, which the server may write to:

Install `sqlite3` first if it is missing (`sudo apt install sqlite3` on Debian and Ubuntu). A stock install does not have it.

```sh
sudo -u ovms-server-x install -d -m 0700 /var/lib/ovms-server-x/backup
d=/var/lib/ovms-server-x/backup/$(date +%F)
sudo -u ovms-server-x install -d -m 0700 "$d"
sudo -u ovms-server-x sqlite3 /var/lib/ovms-server-x/data/ovms.db ".backup '$d/ovms.db'"
sudo -u ovms-server-x cp -p /var/lib/ovms-server-x/data/data.key /var/lib/ovms-server-x/data/jwt.key "$d/"
sudo -u ovms-server-x chmod 600 "$d/ovms.db" "$d/data.key" "$d/jwt.key"
ls -l "$d"
```

If you keep history in SQLite, add the same `.backup` line for `history.db`.

You should see `ovms.db`, `data.key` and `jwt.key` in `$d`, with mode 0600. Then copy `$d` off the machine (rsync, restic, or whatever you use). A backup on the same disk does not protect you from a dead disk.

`data` also holds `files/`, the discussion attachments (SPEC section 26.8). The copies above include it, because they copy the whole directory. Restore it with the database: an attachment row whose file is missing answers 404, and a file whose row is missing is never served.

### Stop, copy, start

```sh
sudo systemctl stop ovms-server-x
sudo sh -c 'umask 077; tar -czf /root/ovms-backup-$(date +%F).tar.gz -C /var/lib/ovms-server-x data'
sudo systemctl start ovms-server-x
sudo ls -l /root/ovms-backup-*.tar.gz
```

`umask 077` makes the tarball mode 0600, owned by root. Write it to a directory only root can read (`/root` here), not to the current directory. The listing must show `-rw-------`.

This copies the databases and keys together. After a clean stop there are no `-wal` or `-shm` files. If any are there, the tarball has them too. The tarball has `initial-admin-password` too, if you have not deleted it.

### The config directory

Back up `/etc/ovms-server-x/` too. It holds the config, the TLS key and the chain. Make the copy owner-only, the same as the others:

```sh
sudo sh -c 'umask 077; tar -czf /root/ovms-config-$(date +%F).tar.gz -C /etc ovms-server-x'
sudo ls -l /root/ovms-config-*.tar.gz
```

The listing must show `-rw-------`. The tarball holds the TLS private key, so keep it as secret as the data backup, and copy it off the host only encrypted.

## MariaDB

The server connects to MariaDB 10.6 or newer, or MySQL 8.0 or newer. MySQL 8.4 is tested and runs openvehicles.com. On MySQL, use `mysqldump` and `mysql` for the commands below.

```sh
( umask 077; sudo install -d -m 0700 /root/ovms-backup
  mariadb-dump --single-transaction ovms > /root/ovms-backup/ovms-$(date +%F).sql )
sudo chmod 600 /root/ovms-backup/ovms-*.sql
```

The shell makes the redirect target with your umask, so the subshell with `umask 077` is needed. Run it as root, so the file belongs to root. Dump the history database too, if it is a separate one. `--single-transaction` takes a consistent copy without locking the tables. Run it as a database user that can read the database. Then also copy `data.key` and `jwt.key` from the data directory (they are files, whichever database you use).

## Restore

### SQLite

1. Stop the server: `sudo systemctl stop ovms-server-x`
2. Put the files back, as the service user. Remove any stale `-wal` and `-shm` files, so SQLite does not mix old and new:

   ```sh
   sudo rm -f /var/lib/ovms-server-x/data/ovms.db-wal /var/lib/ovms-server-x/data/ovms.db-shm
   sudo install -o ovms-server-x -g ovms-server-x -m 0600 /path/to/backup/ovms.db /var/lib/ovms-server-x/data/ovms.db
   sudo install -o ovms-server-x -g ovms-server-x -m 0600 /path/to/backup/data.key /var/lib/ovms-server-x/data/data.key
   sudo install -o ovms-server-x -g ovms-server-x -m 0600 /path/to/backup/jwt.key /var/lib/ovms-server-x/data/jwt.key
   ```

3. Fix the owner and modes before you start. The data directory must be 0700, and the keys and database 0600:

   ```sh
   sudo chown -R ovms-server-x:ovms-server-x /var/lib/ovms-server-x/data
   sudo chmod 0700 /var/lib/ovms-server-x/data
   sudo chmod 0600 /var/lib/ovms-server-x/data/*.key /var/lib/ovms-server-x/data/*.db
   ```

   If you unpack the stop-and-copy tarball instead (`sudo tar -xzf ovms-backup.tar.gz -C /var/lib/ovms-server-x`), run the same three commands afterwards, because `tar` as root makes the files belong to root, and the server could not read them.
4. Start it: `sudo systemctl start ovms-server-x`
5. Check the log for `INFO store - - sqlite ...` and the `listening` lines. Sign in and open a vehicle.

If you restore a database without its `data.key`, the server still starts. It makes a new key, and the old encrypted secrets can no longer be read. Always restore the pair.

### MariaDB

1. Stop the server.
2. Load the dump into an empty database: `mariadb ovms < ovms-2026-12-15.sql`
3. Put `data.key` and `jwt.key` back as above (owner `ovms-server-x`, mode 0600).
4. Start the server.

To restore the config directory, unpack its tarball as root (`sudo tar -xzf ovms-config.tar.gz -C /etc`), then run `sudo chown -R ovms-server-x:ovms-server-x /etc/ovms-server-x`, `sudo chmod 0750 /etc/ovms-server-x` and `sudo chmod 0600 /etc/ovms-server-x/*`, before you start the server.

## Try your restore

A backup you have never restored is a guess. Once, on another machine, restore into a scratch directory and start the server on it (see the quick start in [README.md](README.md)).
