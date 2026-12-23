#!/bin/bash
# Copyright (C) 2026 Open Vehicles Limited.
# SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
#
# Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

# OVMS production cleanup before the migration (Perl server database, MySQL 8.4).
#
# Run it on the production database host as a user that can write the OVMS
# database. The tables are MyISAM: there are no transactions and no undo, so
# step 0 makes a backup first. Every DELETE runs in batches of 10,000 rows,
# because a MyISAM DELETE locks the whole table and the running Perl server
# would wait for one big statement.
#
#   DB=openvehicles ./ovms-cleanup.sh            # counts only (nothing changes)
#   DB=openvehicles ./ovms-cleanup.sh --apply    # backup, then clean up
#
# mysql reads the login from ~/.my.cnf (or add -u/-p options to M below).

set -euo pipefail
# The backup holds user data: owner-only files.
umask 077
DB="${DB:-openvehicles}"
# A name starting with `-` would be read as a mysql/mysqldump option.
case "$DB" in
  -*) echo "refusing database name '$DB': it starts with '-' and would be read as an option" >&2; exit 2;;
esac
# One mysql statement, batch output, no column names.
M() { mysql --batch --skip-column-names "$DB" -e "$1"; }

# A vehicle is stale when it has not reported for 365 days and its record has
# not been changed for 365 days either (a car registered in Drupal recently,
# but not yet connected, is kept).
STALE="deleted = 0 AND v_lastupdate < UTC_TIMESTAMP() - INTERVAL 365 DAY AND changed < UTC_TIMESTAMP() - INTERVAL 365 DAY"

# API tokens: keep the newest few per owner, application and purpose. A
# script that makes a new token on every run uses the newest one, so the old
# copies can go; `lastused` cannot tell (the Perl server never updates it).
KEEP_TOKENS=5
EXTRA_TOKENS="SELECT owner, token FROM (SELECT owner, token, ROW_NUMBER() OVER (PARTITION BY owner, application, purpose ORDER BY created DESC, token DESC) AS rn FROM ovms_apitokens) ranked WHERE rn > $KEEP_TOKENS"

# Print what would be cleaned and what would be kept, changing nothing.
counts()
  {
  M "SELECT 'stale vehicles to mark deleted', COUNT(*) FROM ovms_cars WHERE $STALE"
  M "SELECT 'vehicles already deleted', COUNT(*) FROM ovms_cars WHERE deleted = 1"
  M "SELECT 'history rows expired', COUNT(*) FROM ovms_historicalmessages WHERE h_expires < UTC_TIMESTAMP()"
  M "SELECT 'history rows of deleted vehicles', COUNT(*) FROM ovms_historicalmessages h JOIN ovms_cars c ON c.owner = h.owner AND c.vehicleid = h.vehicleid WHERE c.deleted = 1"
  M "SELECT 'history rows without a vehicle', COUNT(*) FROM ovms_historicalmessages h LEFT JOIN ovms_cars c ON c.owner = h.owner AND c.vehicleid = h.vehicleid WHERE c.vehicleid IS NULL"
  M "SELECT 'push registrations not updated in 90 days', COUNT(*) FROM ovms_notifies WHERE lastupdated < UTC_TIMESTAMP() - INTERVAL 90 DAY"
  M "SELECT 'last-value rows of deleted or missing vehicles', COUNT(*) FROM ovms_carmessages m LEFT JOIN ovms_cars c ON c.owner = m.owner AND c.vehicleid = m.vehicleid WHERE c.vehicleid IS NULL OR c.deleted = 1"
  M "SELECT 'API tokens beyond the newest $KEEP_TOKENS per owner and application', COUNT(*) FROM ($EXTRA_TOKENS) x"
  M "SELECT 'API tokens kept', (SELECT COUNT(*) FROM ovms_apitokens) - (SELECT COUNT(*) FROM ($EXTRA_TOKENS) x)"
  }

# Repeat one batched DELETE until it removes nothing; print the total.
batched()
  {
  local label="$1" sql="$2" total=0 n
  while :
    do
    n=$(M "$sql LIMIT 10000; SELECT ROW_COUNT();")
    total=$((total + n))
    [ "$n" -eq 0 ] && break
    sleep 0.2
    done
  echo "$label: $total"
  }

counts
[ "${1:-}" = "--apply" ] || { echo "(counts only; run with --apply to change data)"; exit 0; }

# 0. Backup of the five tables this touches. The tables are MyISAM, so
#    `--lock-tables` (not `--single-transaction`) is what makes the dump
#    consistent: it locks each table while it is read, and the running Perl
#    server waits for the dump instead of writing into a torn one.
backup="ovms-cleanup-backup-$(date +%Y%m%d-%H%M%S).sql.gz"
mysqldump --lock-tables --quick "$DB" ovms_cars ovms_historicalmessages ovms_notifies ovms_carmessages ovms_apitokens | gzip > "$backup"
# The backup must be whole before anything is changed: `gzip -t` checks the
# CRC of the whole stream (pipefail already stops on a failed dump), and a
# non-empty file is required. A failed check stops here, before step 1.
gzip -t "$backup"
[ -s "$backup" ] || { echo "backup: $backup is empty; not touching the database" >&2; exit 1; }
echo "backup: $backup"
echo "backup: it holds API tokens and vehicle passwords in clear; move it off this host or delete it when the migration is done"

# 1. Mark stale vehicles deleted (and stamp `changed`, as the Drupal module does).
M "UPDATE ovms_cars SET deleted = 1, changed = UTC_TIMESTAMP() WHERE $STALE; SELECT CONCAT('vehicles marked deleted: ', ROW_COUNT());"

# 2. History of deleted vehicles.
batched "history rows of deleted vehicles removed" \
  "DELETE FROM ovms_historicalmessages WHERE EXISTS (SELECT 1 FROM ovms_cars c WHERE c.owner = ovms_historicalmessages.owner AND c.vehicleid = ovms_historicalmessages.vehicleid AND c.deleted = 1)"

# 3. History without any vehicle row.
batched "history rows without a vehicle removed" \
  "DELETE FROM ovms_historicalmessages WHERE NOT EXISTS (SELECT 1 FROM ovms_cars c WHERE c.owner = ovms_historicalmessages.owner AND c.vehicleid = ovms_historicalmessages.vehicleid)"

# 3a. Expired history (the Perl server only purges 2,500 rows per run).
batched "expired history rows removed" \
  "DELETE FROM ovms_historicalmessages WHERE h_expires < UTC_TIMESTAMP()"

# 3b. Last-value rows of deleted or missing vehicles.
batched "last-value rows of deleted or missing vehicles removed" \
  "DELETE FROM ovms_carmessages WHERE NOT EXISTS (SELECT 1 FROM ovms_cars c WHERE c.owner = ovms_carmessages.owner AND c.vehicleid = ovms_carmessages.vehicleid AND c.deleted = 0)"

# 4. Push registrations not refreshed for 90 days (an app re-registers when it
#    next connects).
batched "push registrations removed" \
  "DELETE FROM ovms_notifies WHERE lastupdated < UTC_TIMESTAMP() - INTERVAL 90 DAY"

# 5. API tokens beyond the newest $KEEP_TOKENS per owner, application and purpose
#    (a small table: one statement).
M "DELETE t FROM ovms_apitokens t JOIN ($EXTRA_TOKENS) d ON d.owner = t.owner AND d.token = t.token; SELECT CONCAT('API tokens removed: ', ROW_COUNT());"

# Give the space back (MyISAM keeps deleted rows' space until OPTIMIZE).
M "OPTIMIZE TABLE ovms_historicalmessages, ovms_notifies, ovms_carmessages, ovms_apitokens" >/dev/null
echo "optimized"
counts
