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
