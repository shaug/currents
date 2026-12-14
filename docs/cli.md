# The `currents` command

`currents` sends a request to the owner process as the `cli` client and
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
| `preview` | Sends standard input, one JSON command body, as the `value` of a `Preview` request, byte for byte. |
| `submit` | Previews the command body on standard input and submits it after the owner approves it in the authorization helper. |
| `result` | Sends `GetCommandResult` for `--dataset <UUID> --command <UUID> --digest <64 hex digits>`. |
| `cancel` | Sends `Cancel` for the same three flags. |

The CLI never fills in a dataset ID, head or basis. The caller copies them from
`currents directory`. Any other argument, a missing flag, or a malformed UUID or
digest prints one usage line on standard error, sends nothing and exits 64.

A secret never goes on the command line. Options take no key, capability, approval
or actor, because any process of the user's can read another's arguments. The owner binds the session, and the owner's prompt guards `unlock`.

## Submitting a command

`submit` reads one JSON command body whose `command_id` is a UUID; any other
input exits 65 and sends nothing. On one session it:

1. sends the body as a `Preview`;
2. launches `currents-approve --session <session> --command <command_id>`
   from the same `Contents/MacOS` directory, with empty standard input and
   standard output discarded, and waits for it to exit;
3. when the helper exits 0, sends `Submit` with the identical body and the
   authorization `{"session":<session>,"capability":"","approval":"helper"}`;
4. prints the answer as any other command does.

The approval text `helper` grants nothing; the helper's recorded approval
admits the command. Any answer to the preview other than `Preview` prints as
any other answer does, and `submit` sends nothing more. When the helper does
not approve, `submit` sends nothing more:

| Helper outcome | Exit | Message |
|---|---|---|
| declined, or the owner did not authenticate (1, 2) | 77 | the command was not approved |
| no preview awaits approval (3) | 1 | the preview expired or changed; run `submit` again |
| the helper could not reach the owner (69) | 69 | the approval helper could not reach the owner |
| any other status, a signal, or a helper that could not start | 69 | the approval helper did not run, with its status |

A signal that stops the helper shows as 128 plus the signal number, as a
shell shows it. When the session drops between the preview and the `Submit`'s
answer, `submit` neither reconnects nor submits again. It exits 75 and names
`currents result` with the dataset, the command ID and the digest the preview
answered.

## Output

With `--json`, each run prints one JSON object,
`{"cli":1,"outcome":…,"response":…,"owner":…}`. `outcome` is `response`, `refused`, `unauthorized`, `locked`, `unavailable` or
`result_unknown`. `response` holds the owner's answer bytes unchanged, or null.
For `submit`, it holds the preview answer until a `Submit` answers.
`owner` holds the owner's registration state, or null.

Without `--json`, an answer prints a summary line and the answer's JSON on
standard output. Every other outcome prints one line on standard error. That
line names an error's class and next action, never the request or the error's
detail.

## Exit statuses

| Status | Meaning |
|---|---|
| 0 | an answer that is not `Error` |
| 1 | an `Error` of any class but `unauthorized`, or a preview that no longer awaits approval |
| 64 | usage |
| 65 | standard input that is not one JSON object |
| 69 | the owner is unavailable, the dataset is locked, or the approval helper could not reach the owner or did not run |
| 75 | the result is unknown |
| 77 | `unauthorized`, the owner refused to unlock, or the owner did not approve the command |

When the owner cannot answer, the CLI prints its registration state and the one
action that helps, such as `currents open-settings` while macOS waits for the
user's approval, or `currents unlock` for a locked dataset.

A result is unknown when the request left and no answer came back, so a command
may have committed. For `submit`, `result` and `cancel`, the CLI names
`currents result` with the dataset, command and digest, and the caller keeps
that command ID. For `query`, `preview` and `directory`, it says to run the
request again.
