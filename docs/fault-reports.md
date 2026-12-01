# Fault reports

A server in production fails when nobody is watching. SalTyDB writes down what
it can about each failure, as a report, and can send the report to you by email
or to a webhook. Reports are on by default and stay on the machine; they leave
it only when `Reporting.Email` or `Reporting.Webhook` is configured.

## What is reported

| Kind | When | What the report holds |
| --- | --- | --- |
| `Panic` | The server's own code gives up (an internal error). A release build ends there. | The message, the source file and line, the thread, the stack |
| `UncleanShutdown` | A run ended without being stopped: a crash in native code, the stack or the memory running out, the process killed, the machine going down. Noticed by the next start. | When the run began, its version and process id, the last 60 lines of its event log |
| `Error` | The server logs an event at the error level: a database that cannot be opened, a log that cannot be written, a start that fails | The message, its fields, where it was logged |
| `Stall` | No request has been taken for `StallSeconds` (the threads that take requests are all stuck) | For how long, and what was running |
| `Deadlock` | Transactions wait for each other's locks (a cube one of them owns, a `Synchronized` name): A waits for B, which waits for A. The transaction whose wait closes the cycle gives up at once with a deadlock error (409) instead of all of them waiting out `LockWaitSeconds`. | The database; each transaction of the cycle: what it waits for, who holds that, for how long, its thread and `Work` (the `Work` of its request among the running ones); the stack of the one that gave up |
| `Test` | `saltydb --test-report` | Nothing: it shows that reports arrive |

Every report also holds the time, the `Deployment` name, the host, the
version, the operating system, how long the server had been running, its
databases (names and last transaction numbers), the last 200 events logged, and
the requests and chores running at the time: who, which resource
(`POST /api/v1/ExecuteMDX`), for how long.

A report never holds a request's body, an MDX statement, a cell's value or a
password. Names do appear: users, databases, and whatever a resource path or a
log line names. `IncludeRequests: false` leaves the running requests out, and the access
log's lines (method, path, status) with them. What processes write with `LogOutput` is text
of the model's own making and is left out unless `IncludeProcessOutput` is `true`.

`Pseudonymize: true` names every user by a stand-in, `user-` and ten characters, in the
requests running and in the fields of logged lines that name a user (`user=`,
`administrator=`, `client=`). The stand-in is the same for the same user in every report of
one installation, so reports can still be read together, and is not turned back into the name
without the names to try. The text of a message is left as it is: one that spells a name out
still does. For a record of processing: with it on, a report holds the installation's name,
the machine's name, database names, resource paths and the stand-ins; without it, the users'
names as well.

A report leaves the machine only protected: a webhook is an `https://` address, and the mail
server is signed in to over TLS, unless the other end is this machine or `AllowUnencrypted`
says otherwise. A mail server that offers no sign-in is not sent the password. Report files
are their owner's alone on Linux.

## A panic ends the server

A release build ends the process on a panic (`panic = "abort"`), whichever request or database
it came from, and does not try to carry on: a panic in the middle of a commit could leave memory
holding half of a change, and the log and the checkpoints are the one way back to a state known to
be whole. The report of the panic is written before the process ends, and the next start recovers
every database from its log. The work against panics goes into removing their causes (bounded
arguments, checked arithmetic, threads that may be refused) rather than into catching them. The
tests unwind (they catch panics to report them); code that catches a panic, such as a shard
executor raising a job's panic again in its caller, matters to them only.

## Where reports are

`<Logging.Directory>/reports` (or `Reporting.Directory`), one JSON file per
report, named by time, kind and id:

```
reports/20261119T110905Z-Panic-R6afed8d1a3f100.json
reports/outbox/...          waiting to be sent
reports/running.json        there while the server runs
```

A report is written to disk before anything else is tried, whole or not at all.
With sending configured it is written to `outbox` and moved out once every
configured way has taken it. A sending that fails is tried again after 2, 4,
8 ... minutes, up to an hour apart, and at the next start; a warning in the
event log says why it failed. The report of a panic is on disk before the
process ends, and is sent by the next start. Reports older than `KeepDays` are
deleted, sent or not.

So that a fault repeating itself does not fill a mailbox:

* the same error message is reported once an hour;
* at most `MaxPerHour` reports of errors and stalls are written in an hour;
* the next report says how many were left out (`NotReportedSinceLast`).

Panics and unclean ends are always reported.

## Sending by email

```json
"Reporting": {
  "Deployment": "North Plant, production",
  "Email": {
    "To": ["support@example.com"],
    "From": "saltydb@northplant.example",
    "Server": "smtp.northplant.example",
    "Port": 587,
    "Security": "StartTls",
    "User": "saltydb",
    "PasswordFile": "mail.secret"
  }
}
```

The server speaks SMTP to a mail server the installation is allowed to use: the
organisation's relay, or a mailbox provider's submission server with an account
of its own. The message is plain text: what happened first, then the stack,
what was running and the recent events, then the whole report as JSON. Its
subject is `[SalTyDB] Panic on North Plant, production: <summary>`.

| `Security` | Port | |
| --- | --- | --- |
| `StartTls` (default) | 587 | TLS on the same connection after the greeting. A server that does not offer it is not given the message. |
| `Tls` | 465 | TLS from the first byte |
| `None` | 25 | No TLS: a relay on the same machine or network only |

`User` and the password are optional (a relay that trusts the machine needs
none). Keep the password out of `saltydb.json` with `PasswordFile`: a file
holding only the password, readable by the server's account alone.

A mailbox provider wants an account and usually an application password, not
the account's own (Gmail: `smtp.gmail.com`, 587, an app password of an account
with two-step verification).

## Sending to a webhook

```json
"Reporting": {
  "Webhook": {
    "Url": "https://hooks.example.com/services/T000/B000/XXXX",
    "Headers": { "Authorization": "Bearer ..." }
  }
}
```

Keep an `Authorization` out of `saltydb.json` with `HeadersFile`: a file of its own holding
the headers as a JSON object, read when the server starts and added to `Headers`.

Each report is one `POST` of `application/json`:

```json
{ "text": "[SalTyDB] Panic on North Plant: ...\n<the report as text, cut at 3000 characters>",
  "report": { "Id": "...", "Kind": "Panic", ... } }
```

`text` is what a chat channel's incoming webhook shows (Slack, Mattermost and
the like take it as it is); `report` is the whole report for a collector or a
ticket system. Any answer in the 200s counts as taken. Email and webhook can
both be configured; each report goes both ways.

## Checking that reports arrive

```
saltydb --config saltydb.json --test-report
```

writes a `Test` report and sends it now, the way the config says, and prints
whether it was taken or why not (the mail server's or the address's own
answer). The server need not be running, and may be.

## Reading a report

* **Panic.** `Detail.Message` and `Detail.Location` (file and line) say what
  gave up and where. `Detail.Stack` is the call stack, each frame with its
  function, file and line. On Windows the names and lines come from
  `saltydb.pdb` beside `saltydb.exe` (the packages carry it): without that
  file the server's own frames are misnamed. On Linux they are in the
  program. `Running` usually holds the request that led there.
* **UncleanShutdown.** Nothing of the server's ran at the end, so the report is
  what the log last said. A run that was writing normally and then stops points
  outside the server: the process killed (out of memory: the system's log says),
  the machine restarted, the service's stop timing out.
* **Error.** `Detail.Target` is the part of the server that logged it;
  `RecentEvents` is what led up to it.
* **Stall.** `Running` holds what the threads are stuck in, with how long each
  has run.

## Settings

See [`Reporting` in the configuration reference](configuration.md#reporting).
