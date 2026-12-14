# The `currents` command

`currents` sends one request to the owner process as the `cli` client and
prints the owner's answer. It lives in the app bundle at
`CurrentsApp.app/Contents/MacOS/currents`; the app does not put it on the
`PATH`. It never opens a dataset itself and cannot create one.

## Commands

```text
currents <command> [--json]
```

| Command | What it does |
|---|---|
| `status` | Prints the owner's registration state and whether a session connects. |
| `open-settings` | Opens Login Items in System Settings, where the user approves the owner. |
| `unlock` | Asks the owner to open the locked dataset. The owner shows its own Keychain prompt. |
| `directory [--page-cursor <text>]` | Sends a `Directory` request, which answers the dataset ID, the head and the basis versions. |
| `query` | Sends standard input, one JSON object, as the `value` of a `Query` request, byte for byte. |
| `result` | Sends `GetCommandResult` for `--dataset <UUID> --command <UUID> --digest <64 hex digits>`. |
| `cancel` | Sends `Cancel` for the same three flags. |

The CLI never fills in a dataset ID, head or basis. The caller copies them from
`currents directory`. Any other argument, a missing flag, or a malformed UUID or
digest prints one usage line on standard error, sends nothing and exits 64.

A secret never goes on the command line. Options take no key, capability, approval
or actor, because any process of the user's can read another's arguments. The owner binds the session, and the owner's prompt guards `unlock`.

## Output

With `--json`, each run prints one JSON object,
`{"cli":1,"outcome":…,"response":…,"owner":…}`. `outcome` is `response`, `refused`, `unauthorized`, `locked`, `unavailable` or
`result_unknown`. `response` holds the owner's answer bytes unchanged, or null.
`owner` holds the owner's registration state, or null.

Without `--json`, an answer prints a summary line and the answer's JSON on
standard output. Every other outcome prints one line on standard error. That
line names an error's class and next action, never the request or the error's
detail.

## Exit statuses

| Status | Meaning |
|---|---|
| 0 | an answer that is not `Error` |
| 1 | an `Error` of any class but `unauthorized` |
| 64 | usage |
| 65 | standard input that is not one JSON object |
| 69 | the owner is unavailable or the dataset is locked |
| 75 | the result is unknown |
| 77 | `unauthorized`, or the owner refused to unlock |

When the owner cannot answer, the CLI prints its registration state and the one
action that helps, such as `currents open-settings` while macOS waits for the
user's approval, or `currents unlock` for a locked dataset.

A result is unknown when the request left and no answer came back, so a command
may have committed. For `result` and `cancel`, the CLI names `currents result`
with the same dataset, command and digest, and the caller keeps that command
ID. For `query` and `directory`, it says to run the request again.
