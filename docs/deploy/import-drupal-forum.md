# Importing the Drupal forum

`import-drupal-forum` copies a Drupal 7 forum into the server's discussion
store. It exists only in a build with the `forum` feature. Run it once,
after `import-perl`. It only reads the Drupal database. Without `--live`
the server must be stopped; the command does not detect a running server.
To import while the server runs, use `--live` (below).

```
ovms-server-x import-drupal-forum \
    --config /etc/ovms-server-x/ovms-server-x.toml \
    --from mysql://ovms@db.example:3306/drupal \
    --password-file /etc/ovms-server-x/drupal.password \
    --redirects /etc/apache2/ovms-forum.map \
    --files /var/www/openvehicles/sites/default/files
```

Flags: `--config`, `--from`, `--password-file` and `--redirects` are
required; `--files <dir>`, `--dry-run`, `--live` and `--pid-file <file>` are
optional.

`--from` carries no password. The password file holds the password alone.
The connection requires TLS. `--dry-run` reads both databases, writes
nothing, and prints the same report a real run would.

The report lists, per entity, how many rows were created, kept, and
skipped, then one line per skipped row: the entity, its Drupal id, and the
reason. A row that cannot be imported is skipped; the run continues. The
command exits 1 only when it cannot connect, a table or column is missing,
or the store rejects a write. Exit 2 is a wrong command line.

A second run imports nothing: each category, thread, and post is matched by
its Drupal id. A kept thread's last activity is not touched again.

What is copied:

- The categories, from the vocabulary whose machine name is `forums`,
  including containers, with the tree and the order kept. Where the
  vocabulary has containers, the forums that sit at the top level outside
  any container are imported under one category named Forums, as Drupal
  shows them. A second run finds that category by its slug and creates
  nothing.
- Published forum topics that have a row in `taxonomy_index`. A topic
  without one is reported `not_listed` and skipped, and so are its
  comments. A topic listed in more than one forum is imported once, in its
  current forum. A sticky topic is pinned; a topic with comments closed is
  locked. A thread's last activity is its last imported comment, or the
  topic's last change when it has no comment.
- Each topic's body, then its published comments, oldest first, flat. A
  comment that replies to one earlier than the comment just before it opens
  with a one-line quote and a link to that comment.
- The author, matched to the imported account by username. An author with
  no account keeps the Drupal name and no account link. `uid` 0 is
  Anonymous.
- Embedded `data:` images, decoded and stored as attachments. With
  `--files <dir>`, a reference to `/sites/default/files/<path>` becomes an
  attachment too, when `<dir>/<path>` holds the file: an image is stored as
  an image, and anything else as a file, whatever its extension. A relative
  reference and one on `openvehicles.com` are the same file. A missing file
  stays a link and is reported `file_missing`. Without `--files`, every such
  reference stays a link. A file field is copied as a link.

`--redirects` writes an Apache map of `/node/<nid>`, `/comment/<cid>`, and
`/forum/<tid>` to the new paths, and of each imported
`/sites/default/files/<path>` to its file. The cutover uses it; see
[cutover.md](cutover.md) (phase 2, steps P2 and P3) and the Apache config in
[apache.md](apache.md).

## Live import (`--live`)

`--live` runs the import while the server runs (SPEC 26.14).

```
ovms-server-x import-drupal-forum \
    --config /etc/ovms-server-x/ovms-server-x.toml \
    --from mysql://ovms@db.example:3306/drupal \
    --password-file /etc/ovms-server-x/drupal.password \
    --redirects /etc/apache2/ovms-forum.map \
    --files /var/www/openvehicles/sites/default/files \
    --live --pid-file /run/ovms-server-x.pid
```

- **Refusal.** With `--live` the command exits 1 and writes nothing when
  the forum has a thread or a category that an earlier run of this import
  did not create (one without `legacy_nid` or `legacy_tid`, other than the
  `Forums` category). Live users' posts are never mixed into an import. An
  empty forum passes, and so does a forum that only holds earlier import
  rows, so a second run is allowed.
- **Banner.** Before the run set `notice = "The forum is moving from the
  old site; it will be back shortly."` in `[forum]` and reload the server
  (`systemctl reload ovms-server-x`, or `kill -HUP`). After the run set it
  to `""` and reload again. The key hot-reloads.
- **Reload.** At the end of a successful run (not with `--dry-run`) the
  command sends `SIGHUP` to the process id in the `--pid-file`, so the
  server serves the imported categories without a restart. The server
  writes no pid file; make one, for example
  `systemctl show -p MainPID --value ovms-server-x > FILE`. Without
  `--pid-file`, or when the file is unreadable or names no running process,
  the report prints `reload: kill -HUP <pid>` and you send it yourself. The
  exit code is not changed. `--pid-file` without `--live` is a usage error
  (exit 2).
- `--live --dry-run` reads and reports, writes nothing, sends no signal, and
  still applies the refusal check.
