# Golden corpus for HTTP API v1

`golden_v1.py` replays one fixed request corpus against the Perl reference
server and against ovms-server-x, and compares the status, the content type
and the body. `corpus.json` is one captured run, checked in so the comparison
can be re-read without either server.

A difference the contract records on purpose is asserted as a delta. Only an
undocumented mismatch fails the run.

## Running it

The Perl server needs modules that are not part of a normal install. They live
in the scratch library:

    export PERL5LIB="$HOME/.hermes/profiles/nb/cache/scratch/perl5/lib/perl5"

`DBD::mysql` 4.052, `Crypt::RC4::XS`, `EV`, `AnyEvent`, `JSON::XS`,
`Digest::SHA` and `Digest::MD5` are the ones the server loads. `DBD::mysql`
was built against the local MariaDB client and is not on CPAN's default path,
so a machine without that library cannot run the live comparison.

The live run creates a throwaway database named `ovms_test_perl_<8 hex chars>`
on the server named by `config/local-mariadb.toml`, seeds it from
`ovms_server.sql`, and drops it when the run finishes. The Perl server listens
on two free ports (HTTP and MP). ovms-server-x listens on two more. Nothing
binds 6867, 6868 or 3306.

    python3 checks/golden/golden_v1.py run \
      "$WORK" \
      "$HOME/Documents/ovms/Open-Vehicle-Server/v3/server" \
      target/debug/ovms-server-x \
      ovms-server-x.sample.toml \
      config \
      config/local-mariadb.toml \
      config/local-mariadb.password

`checks/e2e.sh` runs the same command against the release binary. When the
reference tree or `DBD::mysql` is missing it prints two `SKIP` lines and
continues, which is the normal result on a machine without the Perl server.

`checks/e2e.sh --db mysql` runs every e2e gate with the server's stores on
MariaDB instead: the script creates six throwaway `ovms_test_*` databases —
a core and a history pair each for the main server, the account-mail gate's
server and that gate's OIDC server — on the server named by
`config/local-mariadb.toml`, points `[core_db]` and `[history]` at them with
`ssl-mode=REQUIRED` URLs and a copied password file, and drops them on every
exit path. The live comparison above is unaffected: `golden_v1.py` keeps the
Rust side on SQLite and seeds only the Perl reference on MariaDB.

Replay a captured corpus with no server at all:

    python3 checks/golden/golden_v1.py replay checks/golden/corpus.json

## What the corpus sends

`DEMO` gets an S, a D, an L and a Y record. `OTHER` gets a W record and no S
record, which is what exercises the empty-status case. The L record's trip
field is 10, the same value the D record carries, because both records store
`v.p.trip` and the second write would otherwise replace the first.

The records reach ovms-server-x through `golden_feed`, which logs in as a
module and publishes them. The Perl server's MP listener does not complete a
handshake from that process, so the Perl side is seeded by SQL instead. The
two are equivalent for every route except the ones that report whether a
module is connected, and those are a documented delta.

## Deltas

Each one is asserted. A run where the two servers agree on a documented
difference fails, because that means the assertion no longer matches the code.

- `carawake` and `alarmsounding`. SPEC section 8.3 corrects Perl, which tests
  the cooling bit and an unused bit. Awake is doors3 bit 0 and alarm is doors4
  bit 1, so the values are 1 and 2 where Perl returns 0.
- `token-list-masked`. SPEC section 8.3 says the list shows each token masked
  and only real rows. The account has no token, so the list is empty. Perl
  returns the seeded row in full.
- `token-value-redacted`. `POST /api/token` returns a fresh 64 hex character
  token, so the two bodies cannot be equal. The token is masked before the
  compare and the other four fields must match.
- `404-reason`. The contract says an unknown function is `Unrecognised API
  call`. Perl's reason phrase is `Unrecongised API call` (ApiHttpCore.pm:1054)
  and a request to `/api` with no function falls through to that same line.
  This server answers `not found`, which is what the contract says for a path
  that is not an API route.
- `not-an-api`. Perl answers 404 `not found` for a path that is not an API
  route (ApiHttp.pm:204). This server serves the web UI there, which is what
  the UI routes require.
- `tpms-y-dies`. The contract records that Perl's `max` is not imported, so a
  Y record dies in Perl and the response is unverified. This server returns
  the numeric maximum, which is what the contract specifies.
- `lock-typo`. Perl's `GET /api/lock` references `http_request_api_locK_get`
  (ApiHttpCore.pm:784), so the call is not dispatched and Perl returns 404.
  SPEC section 8.3 requires 501, which is what this server returns.
- `module-uplink`. The corpus publishes through a live module on this side and
  by a direct insert on Perl's, so only this side reports a module connected.
- `derived-render`. Records are rendered from the store (SPEC section 7.1), so
  a derived field replaces the text the module sent: S index 13 and 14 come
  from `v.c.state` and `v.c.mode`, and S index 23 renders as `-1` when cooling
  is off. A field past the end of the sent record renders as 0, where Perl
  leaves it out.
