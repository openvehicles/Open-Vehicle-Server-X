# OVMS Server X 5.0.1

The first public release of OVMS Server X, the server of the Open Vehicle Monitoring System, rewritten in Rust. It replaces the Perl server. openvehicles.com has run on it since 1 January 2027.

It is one program with a built-in web interface. Existing modules and phone apps connect to it as they did to the Perl server.

## What you get

- The MP protocol (v2), MQTT (v3) and the old HTTP API, for existing modules and apps.
- A new HTTP and WebSocket API (`/api/v2`).
- A web interface: live status, metrics, commands, history and notifications of your cars, and the administration of users and vehicles.
- Sign-in with a password, passkeys, authenticator codes, or an outside provider such as Google or Apple.
- Push notifications through Apple, Google, Expo and email.
- Storage in SQLite, MariaDB or MySQL 8.4.
- `import-perl`, which copies users, vehicles and history from a Perl server.

## Downloads

| Computer | File |
| :-- | :-- |
| Linux, Intel or AMD | `ovms-server-x-5.0.1-linux-x86_64.tar.gz` |
| Linux, ARM 64-bit | `ovms-server-x-5.0.1-linux-aarch64.tar.gz` |
| Mac with Apple silicon | `ovms-server-x-5.0.1-macos-aarch64.tar.gz` |
| Windows, 64-bit | `ovms-server-x-5.0.1-windows-x86_64.zip` |

The Linux programs need no extra libraries. Each file has a `.sha256` file with its checksum.

These files are the standard server. The website, forum and support desk of openvehicles.com are optional parts that you build from the source.

- New server: [install.md](https://github.com/openvehicles/Open-Vehicle-Server-X/blob/v5.0.1/docs/deploy/install.md)
- From the Perl server: [migrate-from-perl.md](https://github.com/openvehicles/Open-Vehicle-Server-X/blob/v5.0.1/docs/deploy/migrate-from-perl.md) and [perl-differences.md](https://github.com/openvehicles/Open-Vehicle-Server-X/blob/v5.0.1/docs/deploy/perl-differences.md)

## Good to know

- The Mac and Windows programs are not signed with a developer certificate, so the system may warn you when you start them.
- The guides are written for Linux with systemd. Mac and Windows are suited to a trial.
- Make a backup before every upgrade. The database is changed when a new version starts, and an older version may not run on it afterwards.
