# OVMS Server X 5.0.2

A complete demo car, and fixes. Upgrading from 5.0.1 changes nothing in the database.

## Security

- Somebody signed in to the demo car `DEMO` with an app could send a notification with any text to every phone registered for it. That is no longer possible. If your server runs the demo car with a public password, please upgrade.
- No module can sign in as the demo car, also while it is switched off.

## New

- **Demo car.** It now behaves like a complete car, in real time: charging, climate control, locks, valet mode, doors, tyres, trips, every metric, and the usual text commands such as `metrics list` and `stat`. Send `demo help` to see what else you can try. Everybody shares the car, so changes return to normal by themselves. Its vehicle type is now `DEMO`, and a new installation gives it the password `DEMO`, which the apps use. An existing demo car keeps its password.
- **12 V battery history.** The reference voltage and the current are recorded too, unless your configuration has its own `history.sample_metrics`.
- **Website feature** (only when built from the source with `site`): a page with the CE, RoHS and FCC certificates, the old articles at their old addresses, and a new privacy policy.

## Fixed

- MQTT: hidden metrics no longer use up the limit of retained metrics that a client receives when it subscribes. Thanks to Timothy Anderson.
- `import-perl --history-only` pauses between all batches, also from one page to the next. Thanks to Timothy Anderson.
- `import-perl --dry-run` works on a database that is set up but has no users yet.
- A phone that registers for notifications at the moment its session ends gets the answer that it is signed out, and no longer "The store is unavailable".
- Release files are published only when a version tag is pushed, never by a manual run. Thanks to Timothy Anderson.

## For developers of clients

- In the HTTP and WebSocket API, each line of the feature list (command 1) and the parameter list (command 3) is now `<number>,<count>,<value>`. Before, empty values were left out and the numbers were lost. The MP protocol is unchanged.

## Credits

The MQTT, import pacing and release workflow fixes were contributed by **Timothy Anderson (Founder of OC Labs), OC Labs and Passive GDN RM** ([#1](https://github.com/openvehicles/Open-Vehicle-Server-X/pull/1), [#2](https://github.com/openvehicles/Open-Vehicle-Server-X/pull/2), [#3](https://github.com/openvehicles/Open-Vehicle-Server-X/pull/3)). Thank you!

## Downloads

| Computer | File |
| :-- | :-- |
| Linux, Intel or AMD | `ovms-server-x-5.0.2-linux-x86_64.tar.gz` |
| Linux, ARM 64-bit | `ovms-server-x-5.0.2-linux-aarch64.tar.gz` |
| Mac with Apple silicon | `ovms-server-x-5.0.2-macos-aarch64.tar.gz` |
| Windows, 64-bit | `ovms-server-x-5.0.2-windows-x86_64.zip` |

The Linux programs need no extra libraries. Each file has a `.sha256` file with its checksum.

These files are the standard server. The website, forum and support desk of openvehicles.com are optional parts that you build from the source.

- New server: [install.md](https://github.com/openvehicles/Open-Vehicle-Server-X/blob/v5.0.2/docs/deploy/install.md)
- From the Perl server: [migrate-from-perl.md](https://github.com/openvehicles/Open-Vehicle-Server-X/blob/v5.0.2/docs/deploy/migrate-from-perl.md) and [perl-differences.md](https://github.com/openvehicles/Open-Vehicle-Server-X/blob/v5.0.2/docs/deploy/perl-differences.md)

## Good to know

- The Mac and Windows programs are not signed with a developer certificate, so the system may warn you when you start them.
- The guides are written for Linux with systemd. Mac and Windows are suited to a trial.
- Make a backup before every upgrade. The database is changed when a new version starts, and an older version may not run on it afterwards.
