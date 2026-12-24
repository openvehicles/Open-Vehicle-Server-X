# Connect an AI client with MCP

The server has an MCP endpoint. MCP is the Model Context Protocol, which AI clients use to call tools. With a key from your account, an AI client can read your vehicles and, if you allow it, send a few commands.

This is for a vehicle owner. The server settings are in [../deploy/config.md](../deploy/config.md).

## What you need

- An account on the server and at least one vehicle.
- An AI client that can add a custom or remote MCP server and send an `Authorization` header.

A client that supports only OAuth cannot connect in this version. The server has no OAuth sign-in for MCP. It takes an API key.

## 1. Create a key

1. Sign in to the web UI.
2. Open **My Account**, then the **API keys** tab.
3. Press **New key**.
4. Enter a **Label** that names the client, for example `Claude on my laptop`.
5. Tick the permissions (below), then press **Create key**. The server may ask for your password first.
6. Copy the key now. It starts with `ovk_` and the server shows it only once. Tick **I have copied and saved this key.** and press **I saved it**.

Pick one of these:

| Choice | What the client can do |
| :-- | :-- |
| `read` only | Read your vehicles, metrics, notifications and history. It cannot send a command. |
| `read` and `command` | Everything above, and it can send the actions listed below. |

Tick `read` always. A key without `read` is refused. Do not tick `mqtt` or `v2` for this key. They are for other protocols. Make one key for each client, so that you can revoke one without the others.

A key is not limited to one vehicle. It reaches every vehicle of your account.

## 2. Add it to the client

The endpoint URL is your server address followed by `/api/v2/mcp`. For example:

```
https://ovms.example.org/api/v2/mcp
```

In the client, add a custom or remote MCP server and an `Authorization` header:

```
Authorization: Bearer <your key>
```

Put your own key where `<your key>` is, with the word `Bearer` and a space before it. Menus differ from client to client and change often, so follow the client's own help for where to enter these two values.

The key goes in the header only. The server never accepts a key in the URL.

## What the tools do

Every tool except `list_vehicles` takes a `vehicle_id`. The client can get it from `list_vehicles`.

Tools that need `read`:

| Tool | What it does |
| :-- | :-- |
| `list_vehicles` | Lists your vehicles, with an optional `limit` and `cursor`. |
| `get_vehicle` | Shows one vehicle and whether its module is connected. |
| `get_metrics` | Lists the live metrics, with an optional name `prefix`, `limit` and `cursor`. |
| `list_notifications` | Lists recent notifications, with an optional `limit` (1 to 200, default 50) and `cursor`. |
| `get_history_summary` | Shows what history the server holds. |
| `get_history` | Lists history records, filtered by `type`, `from`, `to` and `order`. |
| `get_command` | Shows the state and result of a command by its `command_id`. |

Tools that need `read` and `command`. They do not appear for a read-only key:

| Tool | What it does |
| :-- | :-- |
| `start_charge` | Starts charging. |
| `stop_charge` | Stops charging. |
| `set_charge_mode` | Sets `standard`, `storage`, `range` or `performance`. |
| `set_charge_current` | Sets the charge current, 1 to 255 amps. |
| `start_cooldown` | Starts a cooldown. |
| `set_climate` | Turns the climate control on or off. |
| `wake_vehicle` | Wakes the vehicle. |
| `lock_vehicle` | Locks the vehicle. It needs the vehicle PIN. |

A command goes to the module and can take up to 30 seconds. The tool waits a few seconds, and never past the server's request time limit. If the command is still open, it returns the state and a command id, and the client can call `get_command` for the result. A command that ends in failure comes back as an error result. If the server could not read the state of a command it sent, the result gives the id and says to call `get_command` before sending again.

A `503` or a dropped connection may mean the command was already sent. Check the vehicle before you send it again. The commands you send from the **Shell** tab of the vehicle page show there for that session only. The server's own record of past commands is the `vehicle.commands.list` operation of the HTTP API (`GET /api/v2/vehicles/{vehicle_id}/commands`). The web UI has no page for it.

There are no tools to unlock the vehicle, to turn valet mode on or off, or to use homelink.

If the server refuses something (the vehicle is offline, a rate limit, a missing permission), the tool answers with an error message. The client sees it and can tell you.

## Read this before you give a key the command permission

An AI client can make mistakes. It can also be misled by text it reads, such as a notification or a web page. A key with `command` lets that client act on your car. Give `command` only to a client you trust. Prefer a read-only key. Check what the client is about to do before you approve it, when the client asks.

The `command` permission is about the key, not about MCP. The same key can send any command to your vehicle through the ordinary HTTP API (`vehicle.commands.create`), including a console command. The server's setting that controls `run_console_command` limits only what the MCP endpoint offers.

When you use `lock_vehicle`, the PIN you give it passes through the AI client and the AI provider. The provider may store it. The server hides the PIN in its own logs, but it cannot hide it from the provider. Use `lock_vehicle` only if you accept that.

## Raw console

The server's administrator can turn on a tool named `run_console_command`. It sends one console command to the vehicle, and it can do anything the console can, including unlocking. It is off by default. It also needs a key with `command`. If you run the server yourself, set `[mcp] raw_console = true` only if you want this (see [../deploy/config.md](../deploy/config.md)).

## Revoke a key

1. Open **My Account**, then **API keys**.
2. Find the key by its label. **Last used** shows when it was last seen.
3. Press **Delete**, then **Confirm delete**.

The key stops working at once. Delete the key if you lose the client, if you think the key leaked, or if you no longer use the client.

## If it does not work

- `401`: the key is missing, wrong or deleted. Check the header.
- `400`: the client sent something that is not a valid MCP message. Update the client.
- `403`: the key has no `read`, you used a sign-in token and not a key, your account is disabled, or you must change your password first.
- `404`: the administrator has turned MCP off (`[mcp] enabled = false`).
- `406`: the client did not say it accepts both `application/json` and `text/event-stream`. Use a client that does.
- `415`: the client did not send `Content-Type: application/json`.
- `503`: the server was busy or timed out. A command may already have been sent, so check the vehicle before you send it again.
- The client lists tools but no actions: the key has no `command`.
