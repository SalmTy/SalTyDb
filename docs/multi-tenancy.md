# Multi-tenancy

One SalTyDB server process can host any number of named databases, all declared in the
same configuration file:

```json
{
  "Server": { "DefaultDatabase": "Planning" },
  "Databases": [
    { "Name": "Planning", "Storage": { "DataDirectory": "data/Planning" } },
    { "Name": "Actuals",  "Storage": { "DataDirectory": "data/Actuals" } }
  ]
}
```

## Isolation

Each database has its own model (dimensions, cubes, cells), its own transaction log and
checkpoints in its own data directory, and its own storage/engine settings. If any
database fails to recover, startup is aborted rather than serving partial data.

**What the databases of a server share.** They are one process, under one account. An administrator of
any one of them can, by a process, stop the server (`ServerShutDown`), and, unless
`Processes.AllowExecuteCommand` and `AllowFilesOutsideDirectory` are off for that database (they are on
by default), run programs and reach files as the server's account, the configuration and the other
databases' folders with a program among them. `saltydb.ForgetUser` replaces a name in the one event log,
in the lines about every database, unless it is a present user of any. The loggers and the
configuration are changed from the default database alone; its operators read the whole event log,
another database's the lines that name theirs. Where the administrators of two databases do not trust
each other, give each a server, under an account of its own.

## Addressing

| URL | Database |
| --- | --- |
| `/{Database}/api/v1/...` | The named database (name is case-insensitive) |
| `/api/v1/...` | `Server.DefaultDatabase`, or the first configured database |

The unprefixed form is the path a client written for TM1 sends, which has no place for a
database's name. (Which such clients were run with SalTyDB is in [clients.md](clients.md).)

## Across databases

* `SELECT ... FROM [Database].[Cube]` queries a cube of another database, and
  `[Database].[Cube].(tuple)` reads one of its cells inside an expression. Both run as the
  caller's user in that database, with its groups and security (see
  [mdx.md](mdx.md#cross-database-queries)). A database with security takes the users of
  another for its own only when its `Security.TrustUsersOf` names that database: users and
  passwords are each database's own, and the same name in two of them is otherwise two people.
* Security is set per database: its mode (none, basic, OAuth), its identity provider, its
  users, groups and security cubes (see [security.md](security.md) and
  [configuration.md](configuration.md)).
