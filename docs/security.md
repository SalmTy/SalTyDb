# Security

SalTyDB follows the TM1 security model: users and groups live in control objects, and rights
come from security cubes. Each database has its own users, groups and settings
(`Databases[].Security` in [configuration.md](configuration.md#databasessecurity)).

## Authentication

| `Mode` | Accepted credentials |
| --- | --- |
| `None` (default) | None needed. Every request runs as an administrator. The server starts with it only on a loopback `BindAddress` (`127.0.0.1`, `::1`, `localhost`), or with `Server.AllowUnauthenticatedAccess` set. |
| `Basic` | `Authorization: Basic base64(user:password)` for TM1 native users. |
| `OAuth` | `Authorization: Bearer <JWT>` from an OAuth 2.0 / OpenID Connect provider (Okta, Entra ID, ...). |
| `Mixed` | Either of the above. |

In every mode but `None`, an application token (`Authorization: Bearer sdb_...`) signs in as the
user it was made for (see [Application tokens](#application-tokens)).

* With `None`, whoever reaches the port is the administrator. That the server listens on this
  machine alone says nothing of a proxy on the same machine: one that passes requests on makes
  everybody who reaches it the administrator, and the server cannot tell. Neither does it log a warning
  at start for `Server.AllowUnauthenticatedAccess`. A request sent to a name that is not this
  machine's own is refused ([requests from web pages](#requests-from-web-pages)).
* A request without valid credentials gets `401` with a `WWW-Authenticate` challenge.
* A successful login opens a session and sets the `SalTyDBSessionToken` cookie (`HttpOnly`,
  `SameSite=Strict`).
  Later requests may send only the cookie. TM1 calls its cookie `TM1SessionId`. Most clients
  return whatever cookie they receive; some look for TM1's name, and for those
  [`Server.ReferenceClients`](configuration.md#clients-written-for-tm1) gives the cookie that name.
  The cookie is marked `Secure`, and answers carry `Strict-Transport-Security`, only where the server
  itself speaks HTTPS (`Server.Tls`): behind a proxy that does, have the proxy add both. Every
  database of a server sets a cookie of the same name for the whole address, so in one browser the
  sign-in to a second database takes the place of the first one's.
* The cookie holds a JWT (HS256) with the user (`sub`), the session number (`sid`) and the issue
  time (`iat`), signed with a key generated when the server starts (sessions do not survive a
  restart). The server also tracks each session, so a session ends after
  `SessionTimeoutMinutes` idle, after `SessionMaxHours` however busy (when set), through
  `POST ActiveSession/tm1.Close` or `POST Sessions(n)/tm1.Close`, even though its token is still
  validly signed. (`SessionTimeoutMinutes` `0` counts as 1, not as never. A session opened with a
  password whose cookie never came back ends after 60 idle seconds.)
* Sessions are one node's own, on a cluster: the key of its cookies, its sessions and its counts of
  wrong passwords are in its memory, and gone when it stops. Have a load balancer keep a client on one
  node. A session is closed at the node that has it.
* The configured administrator (`AdminUser`, `AdminPassword` or `AdminPasswordHash`) is created at its first login
  while the database has no administrator, and not afterwards: while there are others (with
  `AdminUser` changed to name a user that is not there), the configured password signs nobody
  in. It is not renamed nor deleted (see [below](#the-configured-administrator)). Give it as `AdminPasswordHash`
  (`saltydb --hash-password`), sealed, or in the environment. A clear `AdminPassword` in the
  configuration file is taken too: the server hashes it when it starts and writes the file
  again with `AdminPasswordHash` in its place, and does not start where it cannot write the
  file ([configuration](configuration.md#a-password-in-clear-text-in-the-file)); the file held
  the password until then, so change it after the first login. A sealed one left after the
  first login is warned about.
* A login with a name that is no user's, or a disabled user's, takes the time of one with a wrong
  password and is slowed down like one (nothing tells a name that exists from one that does not), and the configured administrator's first
  password is compared in constant time.
* Without `Server.Tls`, a server that users reach from other machines logs a warning when it
  starts: passwords, tokens and session cookies then travel readable.
* Credentials are checked before the request's body is read, and off the threads that serve
  connections (a password hash is slow by design). A request with the cookie alone is looked up
  in place.
* A session is its user's as the user is now: the groups are read again when users or memberships
  change (an administrator taken out of `ADMIN` is none in a session opened before), and the
  session of a user who is disabled or deleted is closed, at its next request at the latest (a
  disabled user's `IsActive` reads true until then); so is that of one enabled or made again before
  that request (on a cluster a user enabled again on another node is let on in the sessions of this
  one that sent nothing meanwhile). In a change set of a `$batch` sessions are closed once it has
  committed. A session opened by a token is worth what the token is, also where its cookie alone is
  sent: it has the user's groups as they are at the request and, of an OAuth token, the groups that
  very token names; it ends with the token (an application token revoked or expired, an OAuth token
  past its `exp`). A request that sends credentials beside the cookie goes on in that session only
  where they are of the kind that opened it, for the same user in the same groups: the user's
  password, a later OAuth token of theirs, the same application token, the same administrator
  acting as them. Any other opens a session of its own, with its own cookie. A session that has
  ended (its user, or who acts as them, disabled, deleted or of another password since) is not
  opened again by credentials either: the answer has the cookie of a new one. A session opened
  [acting as another user](#acting-as-another-user) ends too when who opened it may not act as that
  user any more, is disabled or deleted, or has another password. A change of a user's password
  closes the user's other sessions; the session that changed it goes on. A request already admitted
  keeps the rights it was admitted with to its end: the requests of a `$batch` and a request
  answered later (`respond-async`) are one request, and what changed reaches the session's next
  request.
* A token sent with every request (an application token, an OAuth token) has one session: its
  requests share it instead of opening one each, so a client that never keeps the cookie does
  not fill the session list. The session is per token and per user acted as.
* `GET Sessions` lists sessions by number with `=User,Threads`; the token is never shown.
* **Re-authentication** (`Security.ReauthMinutes`, off by default): a session whose user gave
  their credentials longer ago than that many minutes may not create, change or delete users
  and groups (a user's own password and name included), change memberships, make application
  tokens, change the elements of `}Clients` or `}Groups`, take an element out of the dimensions
  of the security cubes (`}Features`, `}ClientProperties` and the like), write the cells or the rules of
  control cubes or delete one (`}ClientGroups`, `}CubeSecurity`, `}ElementSecurity_*`,
  `}CellSecurity_*`, `}ClientProperties` and the like; of the attribute cubes, those of `}Clients` and
  `}Groups` alone are guarded, with the definitions of their attributes), take a backup or a purge, add or
  remove cluster nodes, declare one lost, rebalance the cluster, move a cube to another shard
  (`MoveToShard`), replace a deleted user's name in the logs (`saltydb.ForgetUser`), set the event
  log's levels (`PATCH Loggers`), or `PATCH ActiveConfiguration`; nor save, change or activate a process
  or a chore (what a chore runs on its schedule has every right, and is nobody's sign-in). It is answered `401` with a `WWW-Authenticate` challenge; the
  same request with the credentials sent again (`Authorization` beside the cookie) is let
  through and counts as giving them from then on. A session opened by credentials counts as
  given at its opening; a token sent with every request (an application token, an OAuth token)
  gives them with each request. Reads, other changes of the model and runs are not guarded: such a session
  of an administrator still runs what is there, and a process that is not kept
  (`ExecuteProcessWithReturn`), with the files and commands processes may use. A process (or chore) such a session runs may not
  make those changes either (`AddClient`, `AssignClientToGroup`, a control cube's cells, ...):
  the run fails with the same `401` and is rolled back. Chores run on their schedule are not
  guarded: they were saved by who had given their credentials. Clients made for the reference server ask for the password again only when
  they are told `401`, which is why the setting is opt-in.
* Passwords are stored as Argon2 hashes. `Password` always reads as `null`. A user changes their own
  password and `FriendlyName` (`PATCH ActiveUser` or their `Users('name')`); whether they are enabled, and
  their groups, are for security administrators.
* **Bootstrapping:** the first Basic login as `AdminUser` with the password of `AdminPasswordHash` creates that user
  in the `ADMIN` group. Change the password afterwards (`PATCH Users('Admin')`).

### The configured administrator

The user `AdminUser` names (`Admin` by default) is an administrator whatever its groups, as
the reference server's built-in `Admin` is: taken out of `ADMIN` (by a writer of
`}ClientGroups` who may write at its element of `}Clients`, a process's `RemoveClientFromGroup`), even into a group with no rights, it
still does everything an administrator does, in every security mode and by every route (REST,
MDX, processes and chores it runs, the debugger, a request forwarded by another cluster node):
cube, element and cell security do not reach it, its cells are `Updateable` as an
administrator's, `Type` reads `Admin` and the access review lists the `ADMIN` role for it.
As on the reference server (probed):

* It may not be deleted: `DELETE Users('Admin')` is refused `400`, code `20` ("May not delete
  Admin.") by anyone, and a process's `DeleteClient` of it is a minor error. (The reference
  server answers `175`, "May not delete the active user", to the user itself.)
* It may not be disabled: `PATCH` with `"Enabled": false` is refused `400`, code `67`, and so is
  its `IsDisabled` cell in `}ClientProperties` (another administrator's is an administrator's to write). (The
  reference server refuses enabling or disabling any administrator or security administrator;
  SalTyDB only this one, and takes `"Enabled": true`, so one disabled by
  `MaximumLoginAttempts` or `MaxInactiveDays` can be enabled again.)
* A user's `PATCH` of its groups may not take it out of `ADMIN` while it is in it (`400`, code
  `19`); out of `ADMIN`, its groups are set as anyone's. A writer of `}ClientGroups` who
  may write at its element of `}Clients` (an ordinary user may only where `}ElementSecurity_}Clients` says
  so) and a process with security access still take it out of `ADMIN`, as on the reference server.
* It is not renamed: users have no rename (a `Name` in a `PATCH` is passed over, as there).
* It is not deleted as an element of `}Clients` either, nor a built-in group (`ADMIN`, `DataAdmin`,
  `SecurityAdmin`, `OperationsAdmin`) as an element of `}Groups`, by whichever request or
  function of a process and whoever asks (`400`; in a process an error, and of several elements
  to delete at once none is), nor with the whole dimension.
* A security administrator does not make it (`POST Users` with its name while it is not there is
  refused `400`, code `63`), as it does not change, disable or delete it.
* A security administrator does not set its password, nor any administrator's (`400`, code
  `67`, "You lack the security privileges to change an ADMIN's password.", as there).
* It is known by any spelling of its name that names the same user (case and spaces aside, as
  every name in a model): `DeleteClient('ad MIN')` is refused as `DeleteClient('Admin')` is.

While no user of that name exists, nobody is an administrator by it: the first Basic login
with the configured password makes it (while the database has no administrator), or an
administrator makes it (`POST Users`), when it is an administrator at once, in no group. A
provider's token naming it never makes it, though `AutoCreateUsers` makes other users: in
`OAuth` mode set `AdminUser` to the account meant to administer the database, make that user
in the database (an administrator from the token's groups, with `AdministratorGroupsFromToken`,
or in `Mixed` mode), and its tokens then sign in as the administrator. A user of that name with
a password is the database's own, and a token naming it is refused as for any such user.
A database where a user of that name had been taken out of `ADMIN` finds it an administrator
again. Changing `AdminUser` in the configuration makes the newly named user the administrator from the
next start, and the one named before an ordinary user (an administrator only while in
`ADMIN`).

### OAuth / OIDC

* Tokens are verified against the provider's JSON Web Key Set (`JwksUrl`, or `JwksFile` offline).
  Unknown key ids trigger one refetch, so key rotation works; the keys are fetched again at
  most every 30 seconds (anyone can send a token naming an unknown key), so a token signed with
  a key rotated in within 30 seconds of such a fetch is refused until then. Keys twelve hours old are
  fetched anew with the next token, so one the provider takes back is taken no more. That token waits
  a second for them at most. While the provider does not answer, those of before are taken (it is asked
  every half minute, and the event log has a warning each time), and none a day after they were
  fetched: every token is refused then until it answers.
* `JwksUrl` is an `https://` address, or one of this machine: the server does not start with another,
  since whoever could change the answer on its way would sign in as anybody. Where the provider has no
  HTTPS (a container beside the server), keep its key set in a file (`JwksFile`).
* The server's own calls out (the key set, webhooks, mail over TLS) trust the certificates of
  the operating system's store, a corporate authority installed there included; no list of
  authorities is built in. They go straight to the address: `HTTPS_PROXY` and the like are not
  read.
* `Issuer` and `Audience` must be set: the server does not start in `OAuth` or `Mixed` mode
  with an `OAuth` section that lacks one of them. Without any `OAuth` section, without `JwksUrl`
  and `JwksFile`, or with a misspelled name in `Algorithms`, it starts and refuses every token. A
  token names its issuer, which must be `Issuer` to the letter (a slash at the end counts).
  Its audience must be `Audience`, or have it among several. A token that names no audience
  at all, as the access tokens of Amazon Cognito do, is taken when its `client_id` is
  `Audience`.
* A token is taken between its times: not before `nbf` where it has one, not after `exp`,
  which it must have (a minute's difference between clocks is allowed for).
* A token is signed with one of `Algorithms` (`RS256` and `ES256` unless configured), never
  with a shared secret. A token that does not name its key is taken only when the set has one
  key.
* The user name comes from `UsernameClaim` (falling back to `sub`). The default, `sub`, is with most
  providers an id that stays the same person's for good; a readable name (`preferred_username`,
  `email`) is one some providers let their users or administrators change, or give to somebody else
  later, who is then the same user here: name it only where the provider does not. With Okta's
  access tokens `sub` is itself the sign-in name, and the fixed id is `uid`. A claim inside another is named by a path with dots
  (`realm_access.roles`); a claim whose own name has dots, as the namespaced claims of Auth0
  have, is named whole.
* `AutoCreateUsers` (on unless configured) creates unknown users on their first request. **So whoever
  the provider gives a token for this `Audience` is a user**: with a provider open to the public
  (Google, a tenant people may join by themselves), anybody. Of the token's other claims nothing is
  looked at, neither `email_verified` nor Google's `hd`. Such a user is in no group, and in a database
  without `}CubeSecurity` that is enough to read and write every ordinary cube. Restrict at the
  provider who gets tokens for this client, make `}CubeSecurity`, or turn the setting off and make the
  users yourself.
* Names that differ in case or spaces alone are one user, as every name in a model is
  (`Ann.Lee` and `annlee` are not, `Ann Lee` and `annlee` are): mind a provider whose subjects
  tell upper from lower case.
* A provider's user has no password, and cannot give themselves one, whatever they signed in with
  (`403`; by a process they run a minor error): they would sign in with it past the provider's second
  factor, and after their account there was closed. An administrator can give them one
  (`PATCH Users('name')`): the user is the database's own from then on, and only deleting and making
  them again undoes it.
* **An account closed at the provider is not closed here.** Its tokens end within their lifetime, but
  application tokens the user made go on until they expire, are revoked or the user is disabled here.
  Disable the user here as well.
* A user with a password is the database's own and signs in with it: a token naming that user
  is refused (in `Mixed` mode a provider's account called `Admin` is not the administrator).
* Token groups (`GroupsClaim`: a list of names, or one name) that exist as TM1 groups are added
  to the user's `}ClientGroups` memberships for that request. (Inside a process the
  [capabilities](#capabilities) of the user go by the groups the database has them in alone: a `GRANT`
  or a `DENY` of a token's group does not count there.) Map provider groups to rights by
  creating groups with the same names: the names as the provider sends them, which for
  Microsoft Entra ID are the groups' object ids. (An alias of a group is not its name here, nor is
  an alias of a user the user's: whoever writes attributes writes those.) A group sent as a path (`/name`, as Keycloak
  sends them) is taken by its name. The four administrator groups (`ADMIN`, `DataAdmin`, `SecurityAdmin`,
  `OperationsAdmin`) are the exception: a claim naming one is passed over unless
  `AdministratorGroupsFromToken` is on, and their members are otherwise set in the database.
  A database in `OAuth` mode gets its first administrator that way (turn the setting on, or
  start in `Mixed` mode and put a provider's user into `ADMIN` as the configured
  administrator).

### Application tokens

A user makes a token for an application (a scheduler, an ETL job, a report server), and the
application signs in with it instead of the user's password:

| Request | What it does |
| --- | --- |
| `POST ActiveUser/saltydb.CreateApiToken` `{"Name": "nightly import", "ExpiresInDays": 90}` | Makes a token (`ExpiresInDays` optional: without it the token does not expire). The answer (`201`) holds `ID`, `Name`, `User`, `Created`, `Expires` and `Token`, the secret, shown this once. |
| `GET ActiveUser/saltydb.ApiTokens` | The user's tokens, without their secrets. |
| `POST ActiveUser/saltydb.RevokeApiToken` `{"ID": "..."}` | Revokes a token (`204`). |

* `Users('name')/...` does the same for another user: for security administrators (`ADMIN`,
  `SecurityAdmin`); to anyone else the user is not there (`404`).
* A token acts as its user, with the user's groups as they are at each request. It stops working
  when it expires, is revoked, or its user is disabled or deleted; not when the user's account at an
  identity provider is closed. Revoking a token does not revoke those that were made with it: each is
  revoked by its `ID`. There is no setting that forbids tokens or gives them a longest life; a token in
  use keeps its account from `Security.MaxInactiveDays`.
* **A change of the user's password revokes no token**, whoever changes it: the applications
  that sign in with them go on. Where the password is changed because somebody else may know it,
  revoke the tokens too, since whoever had the password may have made one: `GET
  ActiveUser/saltydb.ApiTokens` lists them with their `Created` times (`Users('name')/...` for a
  security administrator), and `RevokeApiToken` takes each by its `ID`. Disabling the user stops
  all of them at once, until the user is enabled again. The access review
  (`saltydb.AccessReview`) counts every user's tokens.
* **The session a token opened ends with it**: once the token is revoked or has expired, the
  session's next request, with its cookie alone, is answered `401`. A request already admitted (a
  `$batch`, a process) goes on, but what it does from then on makes no token, user or group, sets no
  password and changes no right (`401`; a process asks as it starts).
* The cookie of a token's session is the same for everybody who sends the token, so the session is
  the token's alone: another credential sent beside the cookie (the user's password, another token,
  an administrator acting as the user) opens a session of its own, with its own cookie, and what the
  token's session may do stays the same.
* A token made by a request that signed in with an application token (or by the session it
  opened, or for another user, or acting as one) expires no later than that token, whatever
  `ExpiresInDays` asks for: the answer's `Expires` is what it got. One made with a token that does not
  expire may expire whenever it asks. (An identity provider's token does not bound the tokens its
  user makes: it is a sign-in, as a password is.)
* A request that signed in with an application token, or by the session one opened, sets its user's
  password only with their password as `CurrentPassword`, whatever
  `Security.PasswordChangeNeedsCurrent` says (`403` without it, or with a wrong one, which counts as
  a wrong sign-in, see [password policy](#password-policy)): who finds a token does not have the
  user for good by it. A user without a password is refused; a security administrator sets one. A
  process or chore run so does not set it either (`AssignClientPassword` of the user who runs it is
  a minor error). Other users' passwords are set as the token's user may, without theirs.
* With `Security.PasswordChangeNeedsCurrent`, a user making a token for themselves gives their
  password as `CurrentPassword` beside `Name`, as for a change of the password; without it, or with
  a wrong one, the token is refused (`403`). A security administrator making one for another user
  gives none. A user without a password (one the identity provider signs in) has none to give and
  is refused, as it is refused setting a password: a security administrator makes their tokens.
* Tokens are 256 random bits, start with `sdb_` (so they are told apart from OAuth tokens and are
  easy to spot where they should not be), and are stored as SHA-256 hashes on the user's record:
  in the log, checkpoints and replicas, never the token itself.
* Creating and revoking tokens is in the audit log (`Application token 'name' created`).
* So are every start of the server (`Started (version ...)`) and every change of the
  configuration over REST (`PATCH ActiveConfiguration`: who, the value before and after).

### Acting as another user

An administrator (`ADMIN`) or data administrator (`DataAdmin`) may make a request as another
user by naming that user in the
`TM1-Impersonate` header, with the administrator's own credentials (password, OAuth or application
token). The request, and the session it opens, are that user's: object, element and cell security
apply as for the user, and writes are the user's. A data administrator may so act as somebody in
`OperationsAdmin`, and read the logs, close sessions and set the loggers as them.

**The audit log names who acts**: the sign-in and every change made so are entries of the user that
begin with `(by 'boss', acting as 'kim')`, those of processes, change sets and refused requests among
them. (Only the beginning says so: what follows may hold names and addresses a user chose, and the
same words among them mean nothing.) The event log has a line for each request with credentials (`acting as another user`, with the
administrator and the user), none for those with the session's cookie. Values written to ordinary cubes
are in `TransactionLogEntries` under the user's name alone.

| Situation | Answer |
| --- | --- |
| The caller is neither an administrator nor a data administrator (a security or operations administrator is not enough) | `403` "You need to be a (data-)administrator to be able to impersonate another user." |
| The user does not exist | `400` "The user specified in the impersonation request does not exist." |
| The user is an administrator, or disabled; or a security administrator and the caller only a data administrator | `403` "You have insufficient rights to impersonate the user specified!" |
| The header is empty | Ignored |
| A request with the session cookie only | The session's user (the header is read when credentials are sent), while who acts still may (below) |

Who may act as whom, and the answers (plain text), are as the reference server's.

A session opened so ends with the right to open it: its next request is answered `401` once the
administrator who acts is disabled (enabled again meanwhile or not), deleted, no longer in `ADMIN`
or `DataAdmin`, or has another password (an application token of theirs opens another), and once the user is one
they may not act as. A request already admitted goes on, but changes no user, group, right,
password or token from then on, and revokes no token of the user's (`401`). On a cluster, one disabled and enabled again on another node
between two requests of the session is let on, as with their own sessions.

Four things are not done with the user's rights but with those of who acts, since they outlast
the acting: setting the user's password, making an application token for them, writing the
attributes of `}Clients` and `}Groups` where the user may, and writing the security cubes
(memberships and rights) where the user may. A data administrator acting as a user
is refused them (`400`, code `63`), in the request, in a change set, in the session it
opened, and in the rest of a `$batch` that closes that session; the reference server lets it set the password.
A process it runs as the user changes no security either, whatever its `HasSecurityAccess`. `ADMIN`, and a data administrator in
`SecurityAdmin` too, do them, as they may without acting (a data administrator taken out of
`SecurityAdmin` no more, in an open session either). `SecurityAdmin` and `OperationsAdmin` alone
act as nobody.

Okta example:

```json
"Security": {
  "Mode": "OAuth",
  "OAuth": {
    "Issuer": "https://example.okta.com/oauth2/default",
    "Audience": "api://saltydb",
    "JwksUrl": "https://example.okta.com/oauth2/default/v1/keys",
    "GroupsClaim": "groups"
  }
}
```

Settings by provider. `Issuer` and `JwksUrl` are the `issuer` and `jwks_uri` of the provider's
discovery document (`<issuer>/.well-known/openid-configuration`); the claims are the ones each
provider's tokens carry unless its administrator maps others. Each row is a test of
`single_sign_on` (`crates/saltydb-server/tests`), which signs tokens of that shape with a
simulated authority. **No real provider was signed in to**: the rows are written from what the providers
document, so compare `Issuer` and `JwksUrl` with your provider's discovery document, and the claims with a
token of yours, before you go by one. The `UsernameClaim` column is the claim with a readable name where the
provider has one; such a name (Entra ID's `preferred_username`, Keycloak's, an `email`) is one
some providers let their users or administrators change, so leave the default `sub` unless the
provider keeps the name fixed.

| Provider | `Issuer` | Key set (under the issuer's host, unless one is named) | `UsernameClaim` | `GroupsClaim` | Notes |
| --- | --- | --- | --- | --- | --- |
| Okta (custom authorization server) | `https://<org>.okta.com/oauth2/<server>` | `/oauth2/<server>/v1/keys` | `sub` | `groups` | Access tokens: `sub` is the sign-in name, which an Okta administrator can change; the fixed id is `uid`. Groups need a groups claim added to the authorization server |
| Microsoft Entra ID, v2.0 tokens | `https://login.microsoftonline.com/<tenant>/v2.0` | `/<tenant>/discovery/v2.0/keys` | `preferred_username` | `groups` or `roles` | Groups arrive as object ids; a user in more than about 200 groups gets none in the token: use application roles (`roles`) |
| Microsoft Entra ID, v1.0 tokens | `https://sts.windows.net/<tenant>/` | `/<tenant>/discovery/keys` (on `login.microsoftonline.com`) | `upn` | `groups` or `roles` | The issuer ends in a slash. The test's tokens carry `roles`, not `groups` |
| Auth0 | `https://<tenant>.auth0.com/` | `/.well-known/jwks.json` | a namespaced claim, e.g. `https://<you>/email` | a namespaced claim | The issuer ends in a slash; `Audience` is the API identifier; without a name claim the user is the subject (`auth0|...`) |
| Keycloak | `https://<host>/realms/<realm>` | `/realms/<realm>/protocol/openid-connect/certs` | `preferred_username` | `groups`, `realm_access.roles` or `resource_access.<client>.roles` | `Audience` needs an audience mapper on the client |
| Google | `https://accounts.google.com` | `/oauth2/v3/certs` (on `www.googleapis.com`) | `email` | none | ID tokens; no groups, so rights are given to users in the database. Any Google account that may sign in to the client is let in: `hd` and `email_verified` are not looked at |
| Amazon Cognito | `https://cognito-idp.<region>.amazonaws.com/<pool>` | `/<pool>/.well-known/jwks.json` | `cognito:username` (ID token) or `username` (access token) | `cognito:groups` | `Audience` is the app client id for both kinds of token |
| PingOne | `https://auth.pingone.com/<environment>/as` | `/<environment>/as/jwks` | a mapped name, else `sub` | `groups` (mapped) | |
| OneLogin | `https://<subdomain>.onelogin.com/oidc/2` | `/oidc/2/certs` | `preferred_username` | `groups` | |
| AD FS | `http://<host>/adfs/services/trust` | `/adfs/discovery/keys` | `upn` | `group` (as configured in the claim rules) | Access tokens: the issuer is the discovery document's `access_token_issuer`, named with `http`. ID tokens name its `issuer`, `https://<host>/adfs`: set the one your clients send. One group arrives as text, several as a list |

Signature algorithms beyond the default two are listed in `Algorithms`: `RS384`, `RS512`, `ES384`,
`PS256`, `PS384`, `PS512` and `EdDSA` are read. SAML and sign-in by redirect are not part of the
server: a client obtains the token from the provider and sends it.

## Users and groups

* Control dimensions: users are the elements of `}Clients`, groups the elements of `}Groups`.
* Membership is the `}ClientGroups` cube (`}Clients` x `}Groups`). A cell holds the group name
  when the user belongs to the group. Any text that is not blank makes a member, whatever it says
  (`NONE` too); a blank cell none. Only what is stored counts: what a rule of `}ClientGroups` shows
  makes nobody a member.
* These objects appear when the first user or group is created, together with `}Cubes` and
  `}Dimensions`. Those two list the database's cubes and dimensions and follow every create and
  delete. `}Cubes` lists the control cubes too (attributes, picklists, properties, security), as
  on the reference server, so each has a row in `}CubeSecurity` where a right is written
  directly; `}Dimensions` lists no control dimension.
* The cubes that hold the security model (`}ClientGroups`, `}ClientProperties`, `}CubeSecurity`,
  `}DimensionSecurity`, `}ElementSecurity_*`, `}CellSecurity_*`, `}ProcessSecurity`, `}ChoreSecurity`,
  `}ApplicationSecurity`, `}Capabilities`, `}SecurityOverlayGlobal_*`) are written by `ADMIN` and
  `SecurityAdmin` (without an entry). With `Security.SecurityCubesByRights` (the default), as on
  the reference server, `DataAdmin` reads every one of them, every row, read-only, whatever its
  other groups have on them, and everyone else has what `}CubeSecurity` gives: `READ` lists and
  reads one (cells read-only; a write is refused `400`, code `285`), `WRITE` writes it (a
  membership or a right written counts at once), `NONE` or no entry neither lists, finds
  (`404`), queries (`400`, `65`) nor writes (`404`) it. Element security of a security cube's
  own dimension applies to its rows as to any cube's (for the rows of users, see below): in `}ElementSecurity_<dim>` a user reads
  only the rows of the elements they read, and writes only those they write (`285` at `READ`,
  `404` at `NONE`). A writer of `}ClientGroups` writes memberships of `ADMIN` as any other, as on
  the reference server, in the rows it writes. **By default that is its own row alone** (an ordinary
  user is shown no other user, below): it makes itself an administrator, and is then one, who may do
  the rest. Where `}ElementSecurity_}Clients` lets it write at other users, it makes them administrators
  too, and takes any administrator, the last too, out of `ADMIN` (nothing stops it). To a security
  administrator the `ADMIN` column
  is read-only (`149` in a cellset's `PATCH`, `285` by the update action), whatever its other
  groups may write, and so are, on this server, the cells of the `DataAdmin` column of the users who are not in it, and
  those of a group that has `WRITE` on `}ClientGroups`. That right itself is given by `ADMIN` alone
  ([who makes a data administrator](#who-makes-a-data-administrator)). The configured administrator stays one out of `ADMIN` (see
  [the configured administrator](#the-configured-administrator)), as the reference server's
  built-in `Admin` does, so a database whose `ADMIN` is emptied still has it; give `WRITE` on
  `}ClientGroups` with care all the same. Without the setting nobody else sees them: for other
  users they do not exist (not listed, `404`, refused in MDX), whatever `}CubeSecurity` says.
  Without `}CubeSecurity` no one but `ADMIN`, `SecurityAdmin` and (with the setting)
  `DataAdmin` reads them. Other control
  cubes (attributes, properties, picklists) are read and written, as on the reference server, by
  the rights `}CubeSecurity` gives on them: without `READ` a user does not list one, finds none
  (`404`), queries none (`400`, `65`), names none inside a query, and is shown none of a cube's
  cells' picklists while they may not read its `}PickList_<cube>` (from the attribute, a
  dimension or a subset neither); with `WRITE` they write its cells (attribute values among
  them; with `READ` alone a write is refused `400`, code `285`). `DataAdmin` reads and writes
  them without an entry; `SecurityAdmin` lists and queries them, every value shown empty and
  read-only, and may not write them (`400`, `67`), whatever its other groups have on them. Without
  `}CubeSecurity`, everybody reads these (the attributes of `}Clients` and `}Groups` too, each user of the
  elements they see), `SecurityAdmin` with their values, and only `ADMIN` and `DataAdmin` write them
  (the attributes of `}Clients` and `}Groups` `ADMIN` alone, and who is in both `DataAdmin` and
  `SecurityAdmin`).
* Rights written when a control cube is made, once, as on the reference server (only where
  `}CubeSecurity` exists then): an attribute cube (`}ElementAttributes_<dim>`, made with a
  dimension's first attribute) gets `WRITE` for every group that exists then but the built-in
  ones, but for the attributes of `}Clients` and `}Groups`, whose cubes get none (an attribute of a
  user may say who they are): no ordinary user finds those cubes or writes in them
  until an administrator writes a right there, which holds. A cube of picklists (`}PickList_<cube>`) gets `READ` for the groups whose right on
  `<cube>` is `WRITE` or more then. A group made later gets nothing, a later attribute writes
  nothing, and later changes of the cube's rights do not reach its picklists' cube. An attribute
  cube goes, with its row of rights, when its dimension's last attribute goes; made again, it is
  written again. (A right given in the same transaction, such as earlier in the same process,
  is not yet seen when the cube is made: on the reference server it is.)
* Attribute values stay readable without a right on the attribute cube: element listings,
  `ElementAttributes` and MDX (`Properties`, attributes in `$select`) follow the rights on the
  dimension and its elements.
* **An ordinary user sees of the users themselves alone.** While there is no
  `}ElementSecurity_}Clients`, whoever is in none of `ADMIN`, `DataAdmin` and `SecurityAdmin` (a user
  in `OperationsAdmin` too) has `WRITE` on their own element of `}Clients` and nothing on any other, a
  total of users included. It is element security in every respect: the others are left out of
  element lists, counts, queries, subsets, views and picklists, their attributes are not read, and
  another's name is answered as a hidden element's is. `Users` lists the same.
  * A cube with `}Clients` as a dimension (settings of each user, say) is read and written at one's
    own element by whoever has the right on the cube; a query that names no user reads one's own (the
    slicer axis says so). A formula that looks a setting up (`[Settings].(...)`) names the user,
    `StrToMember("[}Clients].[}Clients].[" + USERNAME + "]")`: without one it reads everybody's default
    member, which shows no value to anybody else ([one value](#one-value-for-everybody)). A
    cell at another user, or at a total of users, is hidden (`404` where it is written).
  * So it is in the security cubes: who reads or writes `}ClientGroups`, `}ClientProperties` or
    `}ElementAttributes_}Clients` by `}CubeSecurity` does so in their own row.
  * Rules and processes read every user, whoever asks for the value or runs them.
  * To let users see others, an administrator makes `}ElementSecurity_}Clients` and writes `READ` (or
    `WRITE`) for a group on the users it may know of. **From the moment that cube is there it alone
    decides, as for any dimension**: a user none of whose groups has a right on their own element no
    longer sees even that, so write those rights too. To show everybody to a group, give it `READ`
    on every user (a rule of the cube does it: `['Staff'] = S: 'READ';`). The cube deleted, each user
    is alone with themselves again.
* **Where users' names still show.** The rule above is about the elements of `}Clients`. A name shows
  where it stands in something else a user may read, or is asked for by name:
  * whoever is in `OperationsAdmin` reads who is signed in and what each runs (`Sessions`, `Threads`), and
    who did what in the logs (`AuditLogEntries`, `MessageLogEntries`), though
    `Users` and `}Clients` show them themselves alone;
  * the author of an annotation, and who changed it last (`Creator`, `LastUpdatedBy`), to whoever
    reads its cell;
  * who holds the lock of a cube or a dimension, in the `LOCK` cell of `}CubeProperties` and
    `}DimensionProperties`, to whoever may read that cube (everybody while there is no
    `}CubeSecurity`; keep it from them with `NONE` there);
  * the owner of a shared sandbox and those it is shared with (`Owner`, `SharedWith`), to each of
    them;
  * `saltydb.Share` and `saltydb.CopyTo` answer `404` for a name that is no user's, and `CopyTo`
    `400`, code `63`, for an administrator's: a user with a sandbox may try names;
  * a name somebody wrote into data, or gave an object: a cell, an element of another dimension, a
    group (below).
* **The groups are named to everybody in queries.** Over REST `Groups` lists the groups a user is
  in, to all but `ADMIN` and `SecurityAdmin` (a data administrator too, who reads the elements of
  `}Groups` all the same). An ordinary user does not find `Dimensions('}Groups')`, but a query or a set expression over
  `}Groups` shows the names of all groups and their attributes, as on the reference server. **It cannot be
  closed**: element security of the groups would be a cube over `}Groups` twice, which is refused. So
  give groups names and attributes that everybody may know: a group named after its one member
  tells who that user is.
* A user reads their own groups through `ActiveUser/Groups`: those the
  database has them in and those the provider's token they signed in with gives them (also as
  `Users('me')/Groups`, `$expand=Groups`, and among the `Users` of such a group). A security
  administrator who lists another user's groups is shown those of the database alone, as
  `}ClientGroups` and the access review have them.
* Built-in groups: `ADMIN`, `DataAdmin`, `SecurityAdmin`, `OperationsAdmin`. They cannot be
  deleted. Their rights are fixed, as on the reference server: their cells in `}CubeSecurity`,
  `}ProcessSecurity` and `}ElementSecurity_<dim>` take no value, from anyone (a write is
  refused `400`, code `285`, a blank too; a process's `CellPutS` is a minor error, "Cell type
  is consolidated"; `ElementSecurityPut` for one of them completes and writes nothing).

| Group | May |
| --- | --- |
| `ADMIN` | Everything; security cubes do not apply. |
| `DataAdmin` | Change the model (dimensions, cubes, rules, views, subsets), but not who may do what: the elements and hierarchies of `}Clients` and `}Groups`, their attributes (definitions, values and the rules of `}ElementAttributes_}Clients` and `}ElementAttributes_}Groups`, whose cells it reads: a write is refused `400`, code `285`), an element taken out of `}Features`, `}Permissions`, `}ClientProperties`, `}SecurityOverlay` or `}ApplicationEntries`, or out of the lists of objects (`}Cubes`, `}Dimensions`, `}Processes`, `}Chores`; to add one, or to group them, is theirs), a security cube's making (an empty one hides what it is for from everybody else), its rules, its deletion (`400`, code `63`; the reference server lets it make one and write those attributes). In `SecurityAdmin` too, it makes security cubes and defines the attributes. Read and write every other cube but the security cubes, every element and every cell: `}CubeSecurity`, element and cell security do not reach it, the entries of its other groups (`NONE`, `READ`) and rights put for `DataAdmin` itself included, as on the reference server. **`}DimensionSecurity` does reach it**: once that cube is there, a dimension none of its groups has `READ` on is not listed or found over REST (`404`, one it has just made too), though cubes over it are queried; write `READ` for `DataAdmin` there. [Overlays](#security-overlays) and [reservations](#data-reservations) hold it as they hold ordinary users. Lock any element that has no entry of its own. Read the security cubes, read-only, with `Security.SecurityCubesByRights`. |
| `SecurityAdmin` | Manage users and groups, and write the cells of the security cubes (without an entry). Making or deleting one of those cubes, or giving it rules, needs `ADMIN`, or `DataAdmin` and `SecurityAdmin` together; the rules of `}CubeSecurity`, `}ProcessSecurity` and `}ChoreSecurity`, and anything of `}ClientGroups` and `}ClientProperties` but their cells, `ADMIN`. See every element of every dimension (of those `}DimensionSecurity` lets it find), and list every other cube. **Where there is a `}CubeSecurity`**, its cells show no value and are read-only, whatever its other groups have on the cube (`DataAdmin` among them), in queries, views and a cube named inside another cube's query alike, and a write is refused (`400`, `67`), as on the reference server. **Without `}CubeSecurity`** (which is not there until somebody makes it) nothing keeps cubes from anybody: it reads and writes the values of the model's cubes as every user does. To keep them from security administrators, make `}CubeSecurity` and write in it what the other groups may. |
| `SecurityAdmin` (what the mask is not) | **It is no barrier to a security administrator who wants the values**: it masks one sign-in, for as long as that user is in the group. It may make an ordinary user in a group that reads a cube, set the password of an ordinary user or make a token for one, or give a group a right, and see the values as that user. Who manages security can reach the data that ordinary users read, and more where [another database](#who-makes-a-data-administrator) lets it. The audit log records it; where that is not enough, let another person hold the role than the one the values are kept from. |
| `SecurityAdmin` (limits) | The administrators are out of its reach: it cannot put anyone into `ADMIN` or take anyone out, nor change, disable or delete an administrator, set its password or make a token for it (`400`, code `63`; its password: code `67`). **Nor does it make a data administrator**, itself included, or sign in as one, **nor give what leads there**: `WRITE` on `}ClientGroups`, a place in a group that has it, `READ` on a process or a chore that changes security. See [below](#who-makes-a-data-administrator). |
| `OperationsAdmin` | See and cancel everyone's threads and sessions in its database, read the audit log and the event log (`AuditLogEntries`, `MessageLogEntries`), the cluster's status and the whole configuration but its secrets, set the loggers and the one setting that can change while the server runs (`Server.BatchParallelReads`). **Not the log of the cells written** (`TransactionLogEntries`), which is for `ADMIN` alone (`403`, code `63`): it has every value written since the last checkpoint, with the names of its elements, whatever the rights on them. The audit log names elements and has what is written in the security cubes: give the group to those who may know that. The event log, the loggers and the configuration are the server's: on a server of several databases only the default database's operators read all of `MessageLogEntries`, set loggers and change the configuration; another database's read the lines that name their database (`database=<name>`). |

### Who makes a data administrator

A data administrator reads and writes every cube. So **only an administrator (`ADMIN`) puts a user into
`DataAdmin`**. A security administrator who is not in `ADMIN` does not, themselves neither, one who is in `DataAdmin`
too included. This is a barrier of this server's own ([compatibility](tm1-compatibility.md)).

| A security administrator, of a user | In `DataAdmin`, or in a group that writes `}ClientGroups` | In `ADMIN` | In neither |
| --- | --- | --- | --- |
| Puts them into `DataAdmin`, or into a group that writes `}ClientGroups` (`Users`, by `POST` and `PATCH`) | is in it: may stay | `400`, `63` | `400`, `63` |
| The same by the cell of `}ClientGroups`, or a load | may be written | `400`, `285` | `400`, `285` (a cellset's `PATCH`: `149`) |
| Sets the password | `400`, `67` | `400`, `67` | yes |
| Makes an application token for them | `400`, `63` | `400`, `63` | yes |
| Enables them again (the user, or `IsDisabled`) | `400`, `63` | `400`, `63` | yes |
| Takes them out of the group | yes | no (`63`, `285`) | |
| Disables or deletes them, revokes a token | yes | `400`, `63` | yes |

**What leads there is `ADMIN`'s to give too**, by whatever road (a cell, a cellset, a load, a change set, a sandbox, acting as
a user), whoever else may write the cube of rights: a security administrator, and an ordinary user with `WRITE` on it. Taking
away stays theirs, and what an administrator has given may be written back as it is.

| Right | For `ADMIN` alone | Refused |
| --- | --- | --- |
| `}CubeSecurity`, a group on `}ClientGroups` | `WRITE` or more: whoever writes the memberships makes themselves an administrator. `READ` is anybody's to give who writes the rights | `400`, `285` |
| `}ElementSecurity_}Clients`, a group on a user | `WRITE` or more, while some group has `WRITE` on `}ClientGroups`: it says at which users that group writes. So are the rules of that cube then, and its deletion, after which everybody has `WRITE` on themselves | `400`, `285`; rules and deletion `63` |
| `}ProcessSecurity` | `READ` on a process with `HasSecurityAccess`, or on one that calls such a process, through others too; and on an element of `}Processes` that has no process: the right would hold for the one an administrator makes of that name | `400`, `285` (a cellset's `PATCH`: `149`) |
| `}ChoreSecurity` | `READ` on a chore with a task that runs such a process, or on an element of `}Chores` that has no chore | the same |
| The rules of `}CubeSecurity`, `}ProcessSecurity` and `}ChoreSecurity` | All of them: what a rule comes to give is not to be told from its text, and one taken away shows the rights written beneath it | `400`, `63` |

* **Which process calls which** is read from its text: a name written there, or in a variable that is given nothing
  else. A name that only the run knows (a parameter, a cell, a text put together from them) may be any
  process's, so a process that calls by one counts as changing security, as long as the database has a
  process with `HasSecurityAccess`. What a program does that a process starts (`ExecuteCommand`) is not known.
* **It counts when the right is given.** A process that is given `HasSecurityAccess`, or a call, later is an
  administrator's doing, and whoever could run it still may: look at its row in `}ProcessSecurity`, and at the chores it
  is in, before you do. So are the users in a group when it is given `WRITE` on `}ClientGroups`: they may write it from then on.
* **The rights on a cube, a dimension, a process or a chore are those of its own element** in `}Cubes`, `}Dimensions`,
  `}Processes` or `}Chores`, never of one that has its name for an alias (whoever writes attributes writes aliases). Elements are taken out of these
  lists by `ADMIN` alone (`400`, `63`), and nothing is made under a name that is another's alias there (`400`, `278`): take
  the alias away first.
* The cells of a membership or a right that is `ADMIN`'s to give show read-only (`Updateable`). A right on
  `}ClientGroups` does not, as it may be written up to `READ`; nor does one on a user.
* The reference server's ordinary user who has `WRITE` on `}ClientGroups`, because an administrator gave it, is one here
  too: they give any membership in the rows they write, `ADMIN` and `DataAdmin` too.

* A session is ended as before, by whoever may ([REST](rest-api.md#users-groups-and-sessions)): one of a data administrator is
  no exception, and one who is disabled or deleted has none.
* The group is known by any spelling and by an alias. A change set is held to it request by request.
* A data administrator in `SecurityAdmin` too, who [acts as another user](#acting-as-another-user), does none of it
  with that user's rights either, and puts nobody into `ADMIN` by them. Their own password and tokens are theirs.
* A process without `HasSecurityAccess` changes no membership and no right, whoever runs it. One with it does what its author,
  an administrator, wrote, for whoever may run it.
* An identity provider's token puts a user into the group only with `OAuth.AdministratorGroupsFromToken`: whoever
  manages the groups there makes data administrators then.

**What this does not close.** Know it before you give somebody the role:

* A security administrator reaches the values ordinary users read, by the ways of the table above: a new
  user in a group that reads the cube, the password or a token of a user who does, a right given to a group.
* **A group that an administrator has let run a process with `HasSecurityAccess` (or a chore of it) is a group as any other**: a
  security administrator puts a user into it, themselves too, who then does by the process what its author wrote. One that puts the
  user of a parameter into the group of a parameter makes them an administrator so, and one that sets any user's
  password sets an administrator's. So have such a process refuse `ADMIN` and `DataAdmin` and the users who are in them, whoever
  it is for: the group's ordinary users can do the same by it.
* **Rights that an administrator lets go by other cells.** Where a rule of a cube of rights reads a cube or an attribute, whoever
  writes that gives the right ([object security](#object-security)).
* **A database that takes this one's users** ([`Security.TrustUsersOf`](configuration.md#databasessecurity) there names
  this one) takes those a security administrator makes here too: a user made here under the name of a data
  administrator or an administrator of that database reads and writes there as they do, by queries of
  `[Database].[Cube]` and their cellsets. Name there only databases whose security administrators you would make administrators.
* A password a security administrator set while the user was in no such group stays theirs to know. When you
  put a user into `DataAdmin` or `ADMIN`, set a new password and look through their tokens
  (`Users('name')/saltydb.ApiTokens`).

The remedy that holds for all: the audit log records each of these changes with who made it (users, memberships, passwords,
tokens, rights), so have somebody else read it, and let the role be held by a person the values need not be kept from.

### Capabilities

As on the reference server, `}Capabilities` (`}Features` x `}Permissions` x `}Groups`) grants
or takes away features per group, with the cell at permission `EXECUTE`: `GRANT` or `DENY`. A
group's `GRANT` gives the feature; otherwise a group's `DENY` takes it away; an empty cell grants
it. A cell that cannot be worked out (its rule fails, is circular or rests on a cell without a
value, or the cube's rules do not compile) counts as `DENY`. `ADMIN` has every feature. The cube appears with the security objects.
So until somebody writes a `DENY`, whoever may run a process that does it reserves and releases for
other users and takes over their reservations.

| Feature | Takes away |
| --- | --- |
| `UseSandbox` | Creating sandboxes |
| `Allow Spreading` | Spreading codes written to cells |
| `Consolidation TypeIn Spreading` | Numbers typed into consolidations |
| `ManageDataReservation` | Reserving or releasing for another user (`CubeDataReservation...`) |
| `DataReservationOverride` | Taking over another user's reservation (the force flag) |
| `RunServerExplorer`, `UsePersonalWorkspaceWritebackMode`, `Allow Export as Text` | Kept for clients; nothing on the server |

`}ApplicationSecurity` (`}ApplicationEntries` x `}Groups`) is created too; with no applications
(`Contents('Applications')` is empty) it governs nothing.

### Password policy

`Security.PasswordMinimumLength` refuses shorter passwords (REST `Users`, `AssignClientPassword`,
and an `AdminPassword` in clear text in the configuration file, which stops the start);
it is 12 unless configured. `Security.PasswordDenyCommon` refuses the passwords tried first by
anyone guessing, whatever their length; it is off unless configured. For a deployment under a
password standard turn the deny list on, or better, sign users in through an
identity provider (`OAuth` mode), whose policy, expiry and second factor then apply.
`Security.PasswordHistory` refuses a user's last passwords (the current one among them) wherever
a password is set (REST, `AssignClientPassword`); the earlier ones are kept with the user as
hashes, as many as it asks for and no more. `Security.PasswordMaxAgeDays` refuses a Basic
sign-in with a password set longer ago (an administrator sets a new one).
`Security.MaxInactiveDays` disables, at its next sign-in with a password or an application
token, an account unused for longer: unused means no sign-in (noted at most once a day), no
password set and not made or enabled again in that time. Accounts are judged when they sign
in, so one past the days shows as enabled in `Users` until it tries;
`saltydb.AccessReview` lists each user's `LastActive` and `PasswordSet` for a review. The
only enabled administrator is never refused or disabled by these two (a warning is logged), and
all three are off unless configured.
`Security.PasswordChangeNeedsCurrent` makes a user give their current password to change it, so
that a session someone else got hold of cannot be made theirs for good (a process that calls
`AssignClientPassword` does not ask for it: offer none with `HasSecurityAccess` that sets the password
of who runs it); and to make an
[application token](#application-tokens), which would do the same. A wrong `CurrentPassword` is a
wrong password of the signed-in user: it is slowed down with the wrong sign-ins of that name and
address (below), the right one refused meanwhile too, and it counts towards
`MaximumLoginAttempts`, inside a change set as well (also one undone by it). One left out does not
count, nor does one sent with another user's password. An administrator acting as a user is
slowed down for itself, and disables nobody by it.
`Security.MaximumLoginAttempts` disables an account after that many failed Basic logins in a row;
an administrator enables it again (`PATCH Users('u') {"Enabled": true}`). The only enabled
administrator is never disabled this way. **It also lets anybody who reaches the port and knows a name
have that account disabled**, by as many wrong passwords: weigh the one against the other, and prefer
slowing down (below) where strangers reach the server.

Wrong passwords are slowed down whatever the settings. Four in a row for one name from one
address cost nothing; the fifth holds that address off for that name for 1 second, and each one after
it twice as long, up to 5 minutes, and a login in that time is answered `401` without the
password being looked at (the right one too). A right password, or 15 minutes without a wrong
one, starts the count again. Names that are no user's, and those of disabled users, are counted the
same (at a disabled user's the right password too), so the answer does not tell which names exist. When
an administrator enables a user, what was counted while it was disabled is forgotten. Each name is counted by itself: one address that
tries a few common passwords at every name is not slowed down (turn `PasswordDenyCommon` on). The
counts, these and those of `MaximumLoginAttempts`, are in the memory of each node: at a cluster of
three nodes one may guess three times as often, and a restart forgets them; an account once disabled
is disabled on every node. The address is the connection's, or, behind a reverse proxy named
in `Server.TrustedProxies`, the client's address the proxy gives in `X-Forwarded-For` (without
it every user comes from the proxy's address, and one user's guesses hold off everyone's
logins for that name). The header is read only from the proxies named there. Password checks are also
limited to as many at once as the machine has cores.

What a sender of logins can use up is bounded too. Requests with credentials wait for their
check in a line that holds no thread (twice as many are checked at once as the machine has
cores); past 4,096 waiting, a request is answered `503` with `Retry-After`, and requests of
sessions already open are not held up by the line. A refused sign-in is written to the audit
log with the name that was sent, up to ten a minute for one address; the rest of that minute
are counted, and the count is written (`490 more sign-ins refused from 10.0.0.1, not written
one by one`). A request refused for its user's rights (a change of the model by a user who
may not make it, answered `400` as the reference server answers, or a `403`) is written there
too, with the method and the path (`Refused: POST Groups`), ten a minute for one user and the
rest counted. The event log's access line of each request (`saltydb::http`) names its user
(empty before credentials were taken) and the client's address. The table of slowed-down names holds 100,000: full, it lets go of those that
guessed longest ago, and a hold in force stays.

REST resources are described in [rest-api.md](rest-api.md#users-groups-and-sessions).

## Object security

Rights are kept in security cubes, as in TM1. Create them like any other cube and write the rights
as strings: `NONE`, `READ`, `WRITE`, `RESERVE`, `LOCK`, `ADMIN`. For an ordinary group `RESERVE` is
`WRITE`, and `ADMIN` is `LOCK`: neither lets anybody change rules, views, elements or public subsets,
which need `ADMIN` or `DataAdmin` membership. `WRITE` on a dimension gives nothing `READ` does not. A
word that is none of these counts as `NONE`.

| Cube | Dimensions | Governs |
| --- | --- | --- |
| `}CubeSecurity` | `}Cubes`, `}Groups` | Cubes |
| `}DimensionSecurity` | `}Dimensions`, `}Groups` | Dimensions |
| `}ElementSecurity_<dim>` | `<dim>`, `}Groups` | Elements of `<dim>` (all hierarchies) |

* A cube of rights is made over the dimensions of the table, in that order (`}ProcessSecurity`,
  `}ChoreSecurity`, `}ClientGroups` and `}Capabilities` over theirs too): over others it is
  refused (`400`), as rights are read by position. So is a `}CellSecurity_<cube>` whose dimensions
  are not some of the cube's followed by `}Groups`: it would restrict nothing. One made so by an
  earlier version still opens and acts as it did: a warning in the server's log
  (`MessageLogEntries`) names it each time its database opens, and what is wrong with it, and
  `Problems` of [`saltydb.AccessReview`](rest-api.md) lists it. Delete it and make it again (in one
  change set, as what a missing security cube would govern is open).
* A user's right is the highest right of any of their groups.
* An element's right is that element's alone: `NONE` on a consolidation leaves its children visible, and
  `NONE` on them leaves the consolidation. A consolidation of another hierarchy has an entry of its own,
  written `Hierarchy:Element`.
* While a security cube does not exist, everything it would govern may be read and written (control
  cubes apart, below), and no ordinary user locks anything. Once it
  exists, an object without an entry for any of the user's groups is `NONE`.
* A dimension with element security is not deleted before its `}ElementSecurity_<dim>` is (`400`), which
  needs `ADMIN`, or `DataAdmin` and `SecurityAdmin` together.
* **Who may write an attribute may give rights, where rights go by it.** An attribute cube gives `WRITE` to
  every ordinary group when it is made ([Users and groups](#users-and-groups)). If a rule of a security
  cube reads an attribute (an owner, an "open" flag), a user with `WRITE` on the element writes the
  attribute and opens what the rule closes: set the row of that attribute cube in `}CubeSecurity` to
  `READ`.
* Control dimensions (`}...`) are not listed in `}Dimensions` and are readable, but for the
  attributes of a dimension: `}ElementAttributes_<dim>` is hidden from whoever may not read
  `<dim>` (no right can be written for it), and for `}Clients` and `}Groups`, of which an ordinary
  user is shown little (see [Users and groups](#users-and-groups)). `}Cubes` and `}Dimensions` list every name, those of
  hidden cubes and dimensions too. Control cubes are
  listed in `}Cubes` and read by their rights: see [Users and groups](#users-and-groups). Without
  `}CubeSecurity`, every user reads the control cubes and `DataAdmin` writes them, but for the security
  cubes, which ordinary users do not find and `DataAdmin` reads only, and the attributes of `}Clients` and
  `}Groups`, which `DataAdmin` reads only.

Effect of the rights (checked against the reference server):

| Situation | Result |
| --- | --- |
| Cube or dimension below `READ` | Hidden from collections. Direct access returns `404`. MDX returns `400`, code `65`. |
| Cube with `READ` over a dimension below `READ` | Listed, without the dimension. Every query and view of it returns `400`, code `65`, whether or not it names the dimension, as on the reference server; so does a query that reads it from another cube or another database. No private view is made of it (`400`, `65`), no cell of it written, traced or annotated, whatever names are given (`400`, `65`; a kept cellset's `PATCH` `188`; an annotation `248`). `DataAdmin` and `SecurityAdmin`, whom element security does not reach, query it as ever. The attribute cube of the dimension is such a cube: listed by its own right, its cells closed. |
| Cell write to a cube below `WRITE` | `400`, code `144` |
| Cell write to a control cube with `READ`, or to an element of it at `READ` | `400`, code `285`, as on the reference server (a string cell read only); a number in a cube read but not written other than an attribute cube (`}ClientProperties`): `144`; a cellset's `PATCH` of a cell with an element at `READ`: `149` |
| Cell write to a cube read with its values masked (`SecurityAdmin`, any cube but the security cubes, where there is a `}CubeSecurity`) | `400`, code `67`, before the value is looked at (a picklist, a string to a numeric cell); a cellset's `PATCH` too |
| Cellset `PATCH` of a cell of a cube read but not written | `400`, code `188` (the cube's update action: `144`, or `285` on a control cube) |
| Cell write to an element at `READ` | `400`, code `149` |
| Element at `NONE`; to an ordinary user every other user, while there is no `}ElementSecurity_}Clients` | Hidden from element lists, MDX sets and cellsets, and counted nowhere: the `Cardinality` of hierarchies and levels, the number of levels and every `$count` are of the elements the user reads (a member once per parent they read, once where they read none of them). Direct access and writes return `404`. |
| Element at `NONE` named by a private or session subset, or a private view, as it is made or changed | `404`, as for a name that is no element's. One made before its element was hidden opens without it. |
| Picklist `dimension:` or `subset:` of a dimension below `READ` | Offers nothing and takes no value but an empty one: each is refused as one not in the list, whether or not the dimension has an element of the name. |
| Picklist `subset:` of a dynamic subset whose query fails for the user because it reads a cube, a dimension or anything else hidden from them | The same: offers nothing and takes no value but an empty one. Give those who write such cells `READ` on what the subset's query reads. A query that fails for everybody is no list: any value is taken. |
| Picklist that goes by a cube another node of the cluster leads, while that node does not answer | `503`, and nothing is written: a value that cannot be checked is refused. An empty one is taken. |
| Picklist whose rule fails, or whose dynamic subset's query is refused for want of memory | `400` (code `278`), and `500` (code `88`): the same. |
| Values loaded with `Cubes('c')/saltydb.LoadCells`, or written by a process | Not held to picklists. The rights to the cells are asked. |
| MDX naming an element at `NONE` | The name is no member: left out of a set, no cell in a tuple, an error as a slicer (as on TM1). Named alone on an axis it is answered as a member that is not there (one tuple of no members, the cell at the first member the user reads; TM1: no tuples), see [TM1 compatibility](tm1-compatibility.md). |
| MDX naming what is no element | `400` "not found", as on TM1. With `Security.HideUnknownMembers`, for users who are not administrators and in dimensions with element security (and in `}Clients`), it is answered exactly as a hidden element's name, so names cannot be tried by queries to learn which elements exist. A mistyped name is then silent for those users. |
| Alias written that a hidden element has already, or that is its name | Refused (`400`, `285`; by `LoadCells` `278`), as any clash is, with `HideUnknownMembers` too; the holder is not named. Whoever may write an alias of one element can so try names, one a write: do not give `WRITE` on the attribute cube where names are not to be learned |
| Model change without `ADMIN` / `DataAdmin` | `400`, code `63` |
| User or group management without `ADMIN` / `SecurityAdmin` | `400`, code `63` |

**What every reader of a cube or a dimension sees as it is written.** These texts are not gone through for names
of hidden elements or cubes:

* the rules of a cube and its drill rules, to those who [read rules](#the-text-of-rules);
* the `Expression` of a public subset and the `MDX` of a public view (the members listed are the user's own).

### The text of rules

A cube's rules name elements, cubes and figures their reader may have no right to. Their text is for `ADMIN` and
`DataAdmin`, and that of the security cubes for `SecurityAdmin` too, who has to know which rights they give. **To
everybody else who reads the cube**:

* `Rules` and `DrillthroughRules` are `null`, as for a cube without rules. **So `null` may mean "not shown".** It is no
  error: a list of cubes that selects them goes on working. `$filter`, `$orderby` and `$count` find `null` too, and
  the cube's `ETag` does not change with them, so that nothing is found out by asking;
* `tm1.TraceCellCalculation` leaves `Statements` empty. `Type` still says `Rule`, and `Value` is there;
* `tm1.CheckRules` names the lines that are wrong and not what is wrong with them, which quotes them.

`Security.RulesTextForReaders` (off unless configured) shows all of it to whoever reads the cube, a security administrator
too, whose values are masked. Turn it on where users are meant to see how figures are made, and then keep names
and figures that not every reader may know out of rules, in a cube the rule reads. Of a cube of another database
that one's setting counts.

What a rule gives stays as it was: its values, that a cell is a rule's (`RuleDerived`, `Type`), the names of the drills of a cell. A process reads
rules as its author wrote it. The event log's diagnostic loggers (`SalTyDB.RuleTrace`, `.RuleChain`), an operator's, name cubes, elements and the
lines of rules, not their text.

**Positions tell that something is hidden.** An element's `Index` and a member's `Ordinal` are its
place among all the elements of the dimension, hidden ones too, as on the reference server: a user
shown 1, 3 and 4 learns that there is a second they may not read, and so how many are hidden before
the last one shown; never a name, a value or an attribute of one. So do an element's `Type` and `Level`,
which are those of the whole dimension: a consolidation of level 2 shown without children has hidden
ones. Where even that may not be known,
have the hidden elements come last in the dimension, or keep them in a dimension of their own.

MDX applies element security after every set is built, so `Members`, `TM1SUBSETALL`, filters and
the axes of a cellset only show readable elements. In a cluster, pushed-down MDX carries the
caller's identity and is filtered the same way on the node that runs it, which takes the other node's
word for who asks ([between the nodes](#between-the-nodes-of-a-cluster)).

Security cubes and memberships are catalog data. In a cluster every node holds them, and they go
through the catalog consensus group.

What a request needs to know of them is worked out from their cells as they are when it asks, and
kept, as other results are, only for as long as the cube has not been written: a membership or a
right given or taken away counts at the next request, by whatever the user signs in with. (On a cluster:
at the node the change was made through. The others have it once it reaches them, normally within
milliseconds. **A node cut off from the others goes on by the rights it had**: until it is in touch
again, a user disabled meanwhile signs in there and sees elements and attributes; cells are refused
where their shard needs the other nodes. Stop such a node where that matters.) Who is in
which group is read in one pass for a listing of users or groups and for the access review. For
sessions and tokens, which ask about one user each, it is kept with `}ClientGroups` from the second
question after a change on. It holds the ids of users and groups alone: who is an administrator by
name (`Security.AdminUser`) and the groups a provider's token names are added at each request, and
are kept for nobody.

The rights stored in `}ElementSecurity_<dim>` and `}CellSecurity_<cube>` are kept the same way, with
the security cube, by group and never by user: a request that asks about many elements or cells goes
through them for its own user's groups, and once a request of other groups does too they are put in
order by group, for everybody. So what is kept is some bytes for each right stored however many users
there are, also where each has a group of their own, and a user moved to another group reads what is
kept of that group. For users whose groups together have many (more than four groups of 256 rights or
more each, or over 1,024 rights beside those of the largest group) the rights of the whole set of
groups are kept too, for all who have the same groups. This part does grow with the number of
different sets of such groups that ask, up to thirty-two times the rights stored, the sets asked for
longest ago given up first. A transaction's or a sandbox's own rights are kept for nobody else, and
what the rules of a security cube give is worked out for each request. All of it counts against
`Server.CacheMemoryMb` with the cubes' other caches.

## Requests from web pages

A browser sends a page's requests with its visitor's session, and reaches a server on the
visitor's network that the page's own site could not. So that a page of another site cannot
change anything through its visitor:

* a request other than `GET`, `HEAD` or `OPTIONS` that names an `Origin` other than the address
  it was sent to is refused (`403`). Programs name none; a browser names the page's with every
  such request. `Server.AllowedOrigins` lists the sites whose pages may (a front end served
  from another address);
* the session cookie is `SameSite=Strict`: a browser does not send it with a request from
  another site at all;
* **a database without security (`Mode` `None`) answers only requests sent to this machine's own name**:
  `localhost`, a loopback address, `Server.BindAddress`, or a host of `Server.AllowedOrigins` (its port
  does not matter). Anything else is refused (`403`), reads too, and the refusal says what to set. A
  page can have the name of its own site lead to `127.0.0.1` once a browser has loaded it; to the
  browser the server is that site then, and its page would read everything and change everything, as the
  administrator. Behind a proxy or in a container where the server is reached by another name, list
  that address in `AllowedOrigins` (`"https://cubes.example.com"`), or better, give the database a `Mode`.
  With `Server.AllowUnauthenticatedAccess` the name is not looked at. A database with security needs
  none of this: the browser has no session for the page's name.

The result of a request answered later (`Prefer: respond-async`) is its sender's: another user
asking for it by its id is told there is none, a user made later under the name of a deleted sender among them. The documents under `Contents('Blobs')` are
listed and read by those who may put them there (`ADMIN`, `DataAdmin`).

## Cell security

`}CellSecurity_<cube>` holds rights per cell for groups: its dimensions are some of the cube's,
then `}Groups`, as on the reference server. For users outside `ADMIN` and `DataAdmin` (cell
security does not reach `DataAdmin` on the reference server, an entry for it included):
* the most permissive level among the user's groups applies to exactly that cell (an entry on a
  consolidation does not reach its children); cells without an entry are unrestricted;
* `READ` cells are read-only, and `NONE` cells show no value; both report `Updateable`
  268435713 (268435717 with `RuleDerived` where a rule gives the cell), and writes to them fail
  (`400`, code 149). Of a `NONE` cell this says only whether a statement of the rules is for it,
  also where the statement leaves the cell its stored value (`STET`): which way a condition of the
  rule went would tell of data the user may not see;
* consolidations still include restricted cells;
* a spread needs the right to write the total it is written to as well as the leaves it reaches, and
  a relative one (`RP` with a reference) the right to read the reference and every populated leaf
  beneath it (`400`, code 149); a cell hidden from the user among them is not named;
* it is deleted with the cube, in the same change and by whoever may delete the cube, as the
  cube's [overlay](#security-overlays) is. A cube made later under the name is not restricted
  by it: write its cell security anew. On a cluster this holds also for one made through a node in
  the moment the cube is deleted through another. (One made once the cube is gone is there for the
  next cube of the name, as on a single server.);
* on a cluster the rights on a cube hold at every node, also while the cube is being moved to another
  shard. The copy of its cells on their way (a cube called `Moving_~<cube>~` and a number, gone when
  the move ends) has no cell security of its own: only administrators (`ADMIN`) see it, or any other
  cube whose name begins with `Moving_~` (0.9.0-beta.27 called the copy so without a number, and
  left it where the server was stopped during the move);
* **control cubes have none, and no overlay**: `}CellSecurity_}ClientGroups` and the like are refused
  (`400`), as they would restrict nothing. One made by an earlier version stays, and `Problems` of
  [`saltydb.AccessReview`](rest-api.md) names it: delete it, and set the group's right on the cube in
  `}CubeSecurity`;
* **an element deleted and made again has lost its entries, and its cells are open then**, as cells
  without an entry are (element security closes in the same case). The entries go with the element's
  cells, also where it is made again in the same change set; a process that puts an element back in the
  same procedure keeps them. A leaf that is given its first child loses them too, and a group made
  again has none. Where dimensions are rebuilt, write cell security anew after it, or give it by a rule,
  which is not lost;
* **on a cluster, a right that a rule takes from the cells of an ordinary cube can lag for a moment** at a node other than
  the one through which such a cell was written; there it counts at once. (So in every security cube, not in those of cells alone.)
  The rule reads the node's own copy of that cube, and the copy follows its leader: it answers with what the leader
  had committed when the node last heard from it, which is every 100 ms and with every write, so normally the lag is of
  milliseconds. A copy whose leader has been silent for 1 second is not read, and the leader is asked: **the lag is 1 second at
  most**, and the time the leader's last message was on its way. (With five copies of a shard or more, a copy that
  is cut off from the others together with their old leader goes on hearing from that one, and can lag for as long as
  they are cut off.) With
  [`Cluster.FollowerReads`](configuration.md#cluster) at `false` every such cell is read at its leader. A right written in the
  security cube itself reaches the other nodes as every change of the model does, normally within milliseconds;
* a cell security cube may be made before its cube, and holds from when the cube is made. A cube
  that lacks one of its dimensions is refused (`400`): delete the old `}CellSecurity_<cube>`
  first. The same is asked of an overlay;
* rules on the cell security cube work as on any cube; `!}Groups` is the group the right is
  asked for (`['Bonus'] = S: IF(!}Groups @= 'Payroll', 'READ', 'NONE');`), in every security cube;
* a right that cannot be worked out is `NONE`: a cell whose rule fails, is circular or gives a
  number, and every cell where the cube's rules do not compile. (Another group's right at the cell
  counts as always, and administrators are not held back.) The event log names the cube and a cell,
  once a minute a cube;
* so is a right that rests on a cell without a value (a circular one, or an
  [error cell](rules.md)) wherever that cell is: one the rule reads, one that the rules of the cells
  it reads lead to, or one beneath a total or a `Consolidated...` function it reads, though the
  total shows a number (a leaf's `IF(['Loop'] > 0, 9, 5)` is 5 where `Loop` goes round in a
  circle). It is the same for everyone who asks and each time, in a sandbox by the sandbox's cells,
  and at every node of a cluster. What lies beneath a child of weight 0 is no part of the total.
  Overlays and capabilities follow the same: such a cell locks, or is a `DENY`;
* a cell at which members of two hierarchies of one dimension meet (rows of one against columns of
  the other: [MDX](mdx.md)) is, where they share one leaf, that leaf's cell, and shows no value
  where the leaf is `NONE`. Where they share several it is a total: it includes the leaves among
  them the user may not read, and shows no value where the cell of any of the members that meet is
  `NONE`. (No entry can name such a cell; who restricts the totals above a hidden leaf restricts it
  too.) The dimension's default member, where it holds every leaf, counts as no member when another
  comes after it: the cell of `Total` and then `North` is that of `North` alone, shown by the
  rights on `North` whatever `Total`'s are; that of `North` and then `Total` asks for both. It is
  written by nobody;
* attributes have no cell security, and no total of cells sums them. Where a query does
  (`[}ElementAttributes_Dim].(...)` over a row whose members share several leaves), the cell shows
  no value to a user from whom one of the elements it sums is hidden (it cannot include the hidden
  one, as other totals do: the attributes of a hidden element are not shown).

What a right over a large total costs is worked out from the rules first: where no rule beneath the
total can pass over a cell without a value, only the total is read. That is so for sums, for
conditions over cells that always have a value (stored ones, and those worked out from them with
`+`, `-`, `*`, `\` and the like), and for balances carried forward along the elements of one or two
dimensions. Otherwise the leaves that can lead to such a cell are gone through, once until something
they read is written, and after a write those the write leads to. A division leads to one only where
there is something to divide (of `1 - ['Cost'] / ['Revenue']` the cells with a cost), or, where it
divides a constant (`1 / (1 + ['Rate'])`), where something it reads is not empty: empty cells are not
gone through and close nothing. Of a total with more than about
four million such leaves it is not told, and the right is `NONE`: let the rule read a smaller total,
or a cell that a process writes. (A number too large to hold, made by `+`, `-` or `*` alone, is
found where it shows in the total, not where a rule passes over it.)

What a `NONE` cell hides is its value where it is shown, not everything that follows from it, as
on the reference server. A total the user may read includes the cells below it that they may
not: with the other cells of the total readable, the hidden one is the difference. And zero
suppression (`NON EMPTY`, `NonEmpty`, a view's suppressed rows) keeps the row of a hidden cell
that holds a value, its cells shown empty: the user learns that the cell is not zero (every
other condition and order of an axis takes such a cell as empty, see
[compatibility](tm1-compatibility.md#zero-suppression)). The same shows by a spread: one that scales what
is there, at a total the user may write, is refused where the hidden leaf holds a value and made where
it is empty. And of a hidden cell a cellset still says whether a statement of the rules is for it (`RuleDerived`) and its
`FormatString`, and `TraceCellCalculation` its `Type` (and the statement with `Security.RulesTextForReaders`, see
[the text of rules](#the-text-of-rules)): both only that a statement is for the cell, the first one, not how a condition in it came out. Where the first may not be known,
restrict the totals above the cell as well. Where the second may not, keep the user from the
element itself: an element at `NONE` ([object security](#object-security)) is in no set, so it
has no row to keep. Where such an element is the one leaf two members share, their cell is
empty, as where they share none, and counts as empty.

## One value for everybody

A cell of a cube has one value. A user who may see it is shown the value the administrator is
shown; one who may not is shown none. No cell is worked out for one user alone:

* totals include the leaves hidden from the user, by element security and by cell security;
* rules read every cell, element and attribute they name as they are, whoever asks, also in cubes
  the user may not read;
* processes read and write as they do for the administrator, and a value spread over leaves of
  which the user may not write one is refused as a whole;
* a cell where members of several hierarchies meet, an attribute summed there, and a cell looked up
  with `[cube].(tuple)` show everybody's value or none. A member hidden from the user makes a tuple
  an empty cell, not the cell without that member, and a default member hidden from the user is
  not replaced by the first the user may see (a query that leaves a dimension out stands at that
  one, and says so on its slicer axis);
* the formula of a calculated member of a query gives nothing where one of the cells it reads is
  hidden from the user, whatever that cell holds, an empty one too: `[Sales] + [Bonus]` is not the
  sales alone where the bonus is hidden, nor `IIF([Bonus] > 0, ...)` the branch for no bonus;
* so does a function over a set that reads a hidden cell: `Sum({[North], [South]}, [Sales])`,
  `Aggregate`, `Avg`, `Median`, `Rank`, `Count(Filter(...))` and the like give nothing where the
  sales of South are hidden, and not a figure without them. `Count(<set>)` reads no cell, and counts;
* a formula that asks something of a member hidden from the user (`IS`, `IsAncestor`, `IsSibling`,
  `IsLeaf`, `IsGeneration`, `Rank`, its name, level or attribute) gives nothing: it is not told no.
  So does one that asks a member the user sees for its hidden parent's name or level, or its weight
  under it (`Properties("PARENT_UNIQUE_NAME")`, `"PARENT_LEVEL"`, `"MEMBER_WEIGHT"`); on an axis, and in
  the properties of members, it is a member without a parent there.

What a user writes in a sandbox differs, as it is meant to. And the formula of a query may differ
from everybody's for one reason: its sets hold the members the user may see, on an axis and in a
formula alike, by whatever road they are made (members named one by one, functions, named sets,
subsets). `Sum`, `Aggregate`, `Count`, `Avg`, `Min`, `Max`, `Median`, `Stdev`, `Rank`, `.Item(n)`
and the like over a set that would hold a member hidden from the user are worked out over the
others. A total among them that the user may see has everybody's value. The reference server also
leaves members whose cell alone is hidden out of a `Sum`; this server shows no value there.
With the sets go the counts of what the user may see (`Levels.Count`, `CHILDREN_CARDINALITY`), and a
unique name in a formula names no parent hidden from the user.

An axis goes on where a formula ends. The conditions and orders that make it, or a set of the
query (`WITH SET`), take a hidden cell as empty (`Filter`, `Order`, `TopCount`, `TopSum`), so that
the rows are the user's own; `NonEmpty` keeps a hidden cell that holds a value, as `NON EMPTY`
does, in a formula too. Such a set of the query is the user's own as well, so a formula that reads it
(`Count([Big])`) gives nothing where a hidden cell was met in making it; so does one that reads a
dynamic subset made by such a cell.

A figure that must be the same for everybody belongs in the cube, as a consolidation of the
dimension or a rule: it is then a cell, which the user is shown as everybody is, or not at all.

## Security overlays

A security overlay locks cells against writes by users outside `ADMIN` (administrators still
write them), as on the reference server. A cell whose lock cannot be worked out (as a right that
cannot, under [cell security](#cell-security)) is locked. Processes maintain it:
* `SecurityOverlayCreateGlobalDefault(cube, mask)` creates `}SecurityOverlayGlobal_<cube>` over the
  cube's dimensions the mask (`1:0:1`) picks, plus `}SecurityOverlay`;
* `SecurityOverlayGlobalLockCell(1|0, cube, elements...)` and `SecurityOverlayGlobalLockNode` lock or
  unlock exactly the cell the elements name (a node lock does not reach the node's descendants);
* `SecurityOverlayDestroyGlobalDefault(cube)` removes it, and so does deleting the cube (the
  reference server keeps it then, for the next cube of the name).

Writes to a locked cell fail with `400`, code 149.

## Object locks

`Cubes('c')/tm1.Lock`, `Dimensions('d')/tm1.Lock` and `.../Elements('e')/tm1.Lock` lock an object
for the caller until `tm1.Unlock`, as on the reference server. Locks apply to everyone,
administrators and the lock holder included, and to process writes as well as REST writes:
* a locked cube takes no cell writes and is not deleted (`400`, code 146; in a process, a minor
  error); its rules and views can be changed;
* a locked element takes no writes to its cells in any cube (code 149); it can be deleted;
* a locked dimension takes no structure changes, sorting among them, and is not deleted (code 67);
  its cubes' cells stay writable;
* what a deletion takes with it counts too: a dimension's attributes, a cube's picklists, drill
  rules, cell security and overlay. Unlock first, in the same change set if you like;
* locked cells report `Updateable` 268435713.

Locking needs `LOCK` (or `ADMIN`) on the object (`}CubeSecurity`, `}DimensionSecurity`,
`}ElementSecurity_<dim>`), of a security administrator too; `WRITE` and `RESERVE` answer code 64.
An element is locked in its dimension's own hierarchy: a consolidation of another hierarchy is not
locked (`400`). Only the holder or an
administrator unlocks (others: code 63); unlocking an unlocked object answers code 248. Locks are
logged, checkpointed and replicated with the catalog, and go away with a deleted element and with
the user who holds them, on every node of a cluster (the reference server keeps a deleted user's
locks, for a user made later under the name to unlock, given `LOCK` on the object). `RESERVE`
grants what `WRITE` does. The holder of a cube or dimension lock shows in the `LOCK` cell of `}CubeProperties` /
`}DimensionProperties`. These property cubes exist with the other security objects and have the
reference server's properties. SalTyDB acts on `LOCK`, `DATARESERVATIONMODE` (see below) and the
dimension sort properties: `SORTELEMENTSTYPE` (`ByName`, `ByLevel`, `ByHierarchy`, `ByInput`),
`SORTELEMENTSSENSE`, `SORTCOMPONENTSTYPE` (`ByName`) and `SORTCOMPONENTSSENSE` (`ASCENDING` /
`DESCENDING`). As on the reference server, a dimension is sorted at its next structure change
(an element or edge added, removed or changed), not when the property is set; a process's
`DimensionSortOrder` sets the properties and sorts at once. Other values are
stored only (`LOGGING`, for one: every change is always logged). `}HierarchyProperties` (level
names and default members) is described in [mdx.md](mdx.md#level-names-and-default-members).

`}ClientProperties` (`}Clients` x `}ClientProperties`) holds per-user properties:
* `ReadOnlyUser` other than 0: the user writes no cells (`400`, code 179); administrators are exempt.
  (By their own requests: a process they may run writes as for anybody.)
* `IsDisabled` follows the user's `Enabled` flag both ways (writing one changes the other); a
  disabled user cannot log in (`401`), and one enabled again either way is in use from then
  (`MaxInactiveDays`);
* `PasswordLastTimeUpdated` is set when a password is set (`yyyymmddhhmmss`, UTC);
* a clear of the cube leaves these three as they are, and with them who is disabled: by a process
  (`CubeClearData`, `ViewZeroOut` of all or some of it, `CubeSliceCopy` with `Clear`) or by the
  spreading code `C` on a cell, a total or a range. `IsDisabled` and `PasswordLastTimeUpdated` show
  what is kept with the user, and `ReadOnlyUser` is itself what keeps the user from writing. Written, a cell of them
  changes as any does (`0` in `IsDisabled` enables the user). (On the reference server a view
  cleared enables the users in it and lets them write.) The other properties are cleared;
* the other properties are stored only (`PASSWORD` stays empty: passwords are kept as hashes
  elsewhere).

## Data reservations

A user reserves a slice of a cube (an element, or any element, per dimension) with process
functions, as on the reference server, which has no REST resources for them. What a reservation
does depends on the cube's `DATARESERVATIONMODE` in `}CubeProperties`:

| Mode | Effect on writes by users outside `ADMIN` |
| --- | --- |
| empty or `OFF` | None (reservations are still kept). |
| `ALLOWED` | A write into another user's reservation fails (`400`, code 239). |
| `REQUIRED` | A write needs the writer's own reservation (code 238); reservations are exclusive. |
| `REQUIREDSHARED` | A write needs the writer's own reservation (code 238); reservations may overlap. |

Administrators and process writes are not checked. Addresses are one string with an element per
dimension, joined by a delimiter (`'|'` by default; empty for any element), e.g. `'a|'`:
* `CubeDataReservationAcquire(cube, user, force, address[, delimiter])` returns 1, or 0 when
  another user's reservation overlaps (except in `REQUIREDSHARED`); with `force` the overlapping
  reservations are removed instead. Acquiring the same address twice keeps one reservation.
* `CubeDataReservationRelease(cube, user, address[, delimiter])` releases the reservation with
  exactly that address (the user's, or else, with `ManageDataReservation`, anyone's) and returns 1,
  or 0 when there is none.
* `CubeDataReservationReleaseAll(cube, user, address[, delimiter])` releases the user's (empty
  user: everyone's) reservations that lie within the address.
* `CubeDataReservationGet(index, cube, user, delimiter)` gives the index-th reservation (newest
  first; empty user: anyone's) as `yyyymmddhhmmss|user|e1|...` (UTC), or an empty string.
* `CubeDataReservationGetConflicts(index, cube, user, address[, delimiter])` gives the index-th
  reservation of another user overlapping the address, in the same form.

An unknown element is a minor error; an unknown cube or user, or a wrong number of elements, aborts
the run. Reservations are logged, checkpointed and replicated with the catalog, and go away with
their cube or user. A reservation of a consolidation covers the elements beneath it
(for writes and for overlaps with other reservations); `CubeDataReservationReleaseAll` matches
by element name.

## Process security

Processes follow `}ProcessSecurity` (`}Processes` x `}Groups`), as on the reference server:
* `}Processes` lists the processes once security objects exist.
* Users outside `ADMIN` see and run only processes with `READ` for one of their groups. Without
  `}ProcessSecurity`, they see none: other processes answer `404`. Their names are no secret: the
  elements of `}Processes` and `}Chores` are listed to every user, as those of `}Cubes` and
  `}Dimensions` are.
* Drill processes (`}Drill_<name>`) follow the same rule: a user outside `ADMIN` sees a cell's drill
  (`HasDrillthrough`, `DrillthroughScripts`) and runs it (the cell's `Execute`,
  `ExecuteCubeDrillthrough`, `ExecuteRelationalDrillthrough`) only with `READ` on its process, so
  without `}ProcessSecurity` only administrators drill. SalTyDB also gives no drill on a cell the
  user may not read by cell security (the reference server offers and runs it there). **The two
  actions by name** (`ExecuteCubeDrillthrough`, `ExecuteRelationalDrillthrough`) **take whatever parameters
  the user types**, elements hidden from them too, and ask for `READ` on the process alone: the rows of a
  relational drill are answered as the process returns them (the view of a cube drill is held to the
  user's rights). Where that tells too much, have the process check the user, or give no `READ` on it.
* Only `READ` and `NONE` are valid in `}ProcessSecurity` (other values: `400`, code 285).
* Only administrators create, change or delete processes (`400`, codes 63 and 67).
* What a process does is for `ADMIN`, and for a `DataAdmin` who may run it: users who may only run it see its name,
  parameters (with their defaults) and variables, with empty procedures and a `DataSource` that holds its `Type` alone
  (no file, server or user names). A chore's readers see the parameters its tasks give.
* The error log of a run is an administrator's to read. A user whose run (`tm1.Execute`, a drill) is
  aborted is told so and which log it is, not its lines, which hold records of the source and names of
  elements. (The reference server answers with the lines.)
* **A run does what its process says, whoever started it**: a user who may run it changes by it data,
  dimensions, cubes, rules, views and subsets, reads and writes files, starts programs
  (`ExecuteCommand`), uses ODBC, deletes other users' sandboxes and stops the server
  (`ServerShutDown`), as far as its author wrote it and the
  [settings](configuration.md#databasesprocesses) let any process. But changing security
  (`AddClient`, `DeleteClient`, `AddGroup`, `DeleteGroup`, `AssignClientToGroup`,
  `RemoveClientFromGroup`) aborts it unless the process has `HasSecurityAccess`, and so does
  writing a security cube's cells (`CellPutS` into `}ClientGroups`, `}CubeSecurity` and the others)
  and taking an element out of a dimension those cells are kept by (`UseSandbox` out of
  `}Features` would lift every `DENY` of it),
  whatever the user may write in the cube, as on the reference server. With it, whoever may run
  the process changes security, so `ADMIN` alone gives `READ` on it, on what calls it and on their chores
  ([who makes a data administrator](#who-makes-a-data-administrator)). Each process goes by its own `HasSecurityAccess`: one called with
  `ExecuteProcess` (or `RunProcess`) by a process that has it does not inherit it, and one that has
  it changes security when called by a process that does not.

Chores follow `}ChoreSecurity` (`}Chores` x `}Groups`) the same way: users outside `ADMIN` see and
run only chores with `READ`; only administrators change them. Who may run a chore needs no `READ` on its
processes. A chore's tasks run with the
caller's security access; one run on its schedule, or at the start, is the configured
administrator's (`AdminUser`). `ElementSecurityPut` also counts as a security change.

**The database's own files.** No process reads, writes or deletes the files the database keeps in its
data folder: its logs, checkpoints, run files and consensus logs, the audit log and its lock, by
whatever path, short name or link they are named, and whatever `Processes.AllowFilesOutsideDirectory`
says; nor those of the other databases of the server, nor the same files in the backups below
`Storage.BackupDirectory`. (They hold the hashes of passwords and every cell.) Closed are, by their
names in any case of letters: `audit.ndjson`, `audit-*.ndjson`, `*.sdtl`, `*.sdcp`, `*.spill`, `database.lock` and
`runs.unnamed`, the `*.sdrun` and `*.sdflt` in `runs`, everything in `raft`, in the numbered folders
of `shards` and in `backup-staging-*`, and `backup.json` in a backup. Every other file is a process's
as before. **A backup copied or moved to another folder is an ordinary file to processes**: keep it
where the server's account does not read it, or switch `AllowFilesOutsideDirectory` off. The program that `ExecuteCommand` starts and an
ODBC driver are not held to it: they are the server's account's.

## Private objects

Private views (`Cubes('c')/PrivateViews`) and private subsets
(`Hierarchies('h')/PrivateSubsets`) belong to the user who creates them. They are logged,
checkpointed and replicated with the catalog, and are removed with their user, cube or dimension.
* Any user who can read the cube or dimension may create them.
* Nobody else sees them, administrators included.

[Sandboxes](rest-api.md#sandboxes) are their owner's too, until shared: a user one is shared with writes
in it, publishes it by their own rights, and discards its changes, the owner's among them.

## Forgetting a deleted user

A deleted user stays named where their actions were recorded. `POST saltydb.ForgetUser`
`{"Name": "..."}` (full administrators; refused while a user of the name exists in any database of the
server, and on a cluster, where each node keeps its own logs) takes any other name, whether it ever was
a user's or not, and replaces the name by a stand-in made for the occasion
(`erased-` and ten random hex digits; nothing keeps the two together):

* in the audit log, every file of it: the user of an entry, and the name where it stands alone in
  its description and, in the entries of users and refused requests, its object name (any case
  of letters; not inside a longer name; a cube, dimension or process of the same name keeps its
  own). The chain is made again over the entries and checks whole with `--verify-audit-log`; a
  log whose chain is already broken is not rewritten (that would make what was changed in it
  look whole), and one whose files cannot all be written again is left as it was. The files
  are written aside whole first; a server that stops while they take the old ones' places
  finishes that when it opens the log again (`audit.ndjson.rewriting` marks it). A copy
  of the log taken before (a backup, a log shipper's) still has the name and the old hashes; the
  last line written says how many entries were changed and from which entry the chain was made
  again, without the name.
* in the event log's files (`saltydb-events.ndjson.*`), which are the whole server's, lines about other
  databases included: each line's text values, every file but
  the newest, which the server is writing into: the answer names it as `EventLogLeft`; run the
  action again after the next day's file has started.
* as the author of annotations (`Creator`, the last to change one). The text of an annotation is
  left as it is.

The write-ahead log segments that still name the user (the changes they made, the user made,
their groups, their private views) go with the next checkpoint: `POST saltydb.PurgeDeleted` takes one at once.
Not reached: backups, fault reports already written (`Reporting.Pseudonymize` names users by a
stand-in in new ones), copies of the logs made elsewhere, and the name where a person typed it
into data (a cell, an element, an annotation's text).

## What the audit log holds

With `Engine.AuditLog` (on unless configured), `AuditLogEntries` lists, for `ADMIN` and
`OperationsAdmin`:

* changes of the model: objects made, changed and deleted, users, groups and their memberships,
  application tokens. The like changes of one transaction to one object are one entry, with the first
  and the count;
* **what is written in the cells of the security cubes** (`}ClientGroups`, `}CubeSecurity`,
  `}ElementSecurity_*`, `IsDisabled` in `}ClientProperties` and the others), by a request, a cellset, a
  load or a process: one entry a cube and transaction, with the first five cells and their values and
  the count of the rest (`Cells written: ('kim', 'Sales') = 'Sales', ... and 995 more`), or `All cells
  cleared`. Of the attributes of `}Clients` and `}Groups` the cells are named, not what was written. Cells
  of other cubes are not in this log;
* sign-ins and refused ones, sign-outs, accounts disabled, requests refused for want of rights, and who
  [acted as](#acting-as-another-user) whom;
* starts of the server, changes of the configuration and of the loggers (`Level set to Off`), a user's
  name forgotten, a node declared lost, and the programs processes start.

On a cluster each entry is in the log of the node that was asked, at that node alone: read every
node's. A change whose answer was lost is entered as `sent, without an answer`. Not in the log: object
locks, threads cancelled, backups and purges.

## Sending the audit log to a log collector

The server writes its audit log to files and has no network output of its own for it (no syslog,
no collector protocol): an agent on the same machine that follows the files sends them on, over
TLS where the collector takes it, keeps its place across restarts, and never holds the server up.

* The audit log is `audit.ndjson` in the database's data folder, one JSON object a line; a line
  ends with a newline once it is written whole (a line cut short by a stop is taken off when the
  database opens). An entry:

  ```json
  {"id":42,"time":1796000000000,"user":"ann","description":"Signed in with a password from 10.0.0.5","object_type":"User","object_name":"ann","hash":"9f2c...64 hex digits"}
  ```

  `id` counts the entries from 0 across files; `time` is milliseconds since 1970-01-01 UTC;
  `hash` is the SHA-256 chain (`--verify-audit-log`). `object_type` is the kind of thing
  (`Cube`, `Dimension`, `User`, `Group`, `Request`, `Process`, ...).
* Past `Engine.AuditLogMaxMb` the file is renamed `audit-<time>-<id>.ndjson` and a new
  `audit.ndjson` begun: have the agent follow `audit*.ndjson` and track a file across a rename
  by its identity, not its name, so that nothing is sent twice or left out. Files put aside are
  deleted after `Engine.AuditLogKeepDays`: keep it longer than the agent can be behind.
* The event log (`saltydb-events.ndjson.<date>` in the log folder, a file a day) is JSON lines
  too, and is sent the same way where operations want it.
* A copy kept by the collector is also what shows a log changed on the server: compare the
  hash of its last entry with the server's. `saltydb.ForgetUser` rewrites the server's copy; it
  does not reach the collector's.

## Secrets at rest

The server's secret key is a file kept apart from the data: `Server.SecretKeyFile` names it (or
`SALTYDB_SECRET_KEY_FILE`), and a key inside a database's data or backup folder is refused, since
it would travel with every copy of the data. What is sealed with it (ChaCha20-Poly1305) opens with
it only:

* **Process data-source passwords** are sealed as a process is stored, so that password is in clear
  neither in the model nor in the
  write-ahead log, checkpoints and backups; a process reads it clear when it
  runs. Only the data source's own `password` is: one typed into a procedure (`ODBCOpen`), a query, a
  connection string or a parameter is stored as written, a parameter's default shown to everybody who
  may run the process, and a chore's to everybody who may run the chore. Over REST it shows as `********`. Passwords stored in clear before the server had a key
  are sealed when it starts (on a cluster, as each process is saved again). A process whose
  password was sealed with another key stops at its data source and says so.
* **The configuration's secrets** may be written sealed: `echo <secret> | saltydb --seal --config
  saltydb.json` prints `sealed:v1:...` for `Cluster.Secret`, `Reporting.Email.Password`,
  `Reporting.Webhook.Url` and `Headers`, and `Security.AdminPassword`. A file of a secret
  (`PasswordFile`, `SecretFile`, `HeadersFile`, `SALTYDB_ADMIN_PASSWORD_FILE`) may hold a sealed
  first line.
* **Private keys**: `saltydb --seal-file server.key server.key.sealed` seals a TLS private key (the
  server's `Server.Tls.KeyFile`, a node's `Cluster.Tls.KeyFile`) as a whole.

Making a key:

| | |
| --- | --- |
| `saltydb --new-secret-key secret.key` | A portable key: the same file opens on any machine. Keep it to the server's account (mode 600 on Linux; on Linux it can also be given as a systemd credential, `LoadCredential=`, and named under `$CREDENTIALS_DIRECTORY`), and keep a copy of it where only you can read it |
| `saltydb --new-secret-key secret.key --protect` | Windows: the key protected by the system for this machine (Data Protection API). A copy of the file, or a backup of it, opens nowhere else; should the machine be lost, what was sealed with it is entered again |
| `saltydb --protect-secret-key portable.key secret.key` | Windows: a copy of a portable key protected for this machine. Every node of a cluster has the same key (data-source passwords are sealed by the node where the process is saved and opened by every node): make one portable key, protect a copy on each machine, and keep the portable one apart |

### The key in the Linux kernel keyrings

On Linux the key can live in kernel memory instead of a file: `Server.SecretKeyring` names a
`user` key, found in the server's own keyrings, the user's keyring, or the user's persistent
keyring. Nothing on disk then holds it, and it is gone at the next boot, so it is put there at
each start, as the server's user, from where the key really lives:

```ini
[Service]
User=saltydb
# The key sealed to this machine's TPM (systemd-creds encrypt --with-key=tpm2 ...):
LoadCredentialEncrypted=saltydb.key:/etc/saltydb/saltydb.key.cred
ExecStartPre=/bin/sh -c 'saltydb --keyring-add-secret-key - saltydb < "$CREDENTIALS_DIRECTORY/saltydb.key"'
ExecStart=/opt/saltydb/bin/saltydb --config /opt/saltydb/config/saltydb.json
KeyringMode=shared
```

with `"SecretKeyring": "saltydb"` in `Server`. `--keyring-add-secret-key <portable key file> <name>`
reads a portable key from a file, or with `-` from its input (a vault's command line, say);
`--persistent` puts it in the user's persistent keyring, which outlives the user's sessions
(by default three days without use). The key is readable by that user's processes.

Without a key the server works as before, and says at start which processes hold data-source
passwords in clear. A key, once used, is kept: a new one leaves what was sealed with the old one
unopenable (`--new-secret-key` does not overwrite a file).

## Data at rest

The server does not encrypt what it stores. A database's data folder (the transaction log, the
checkpoints, the run files of large cubes, sandboxes, the audit log), a cluster node's consensus
logs and snapshots, backups and the server event log are plain files: whoever reads the disk, or
a copy of it, reads the data. This is by design, to keep the server simple: encryption of data
at rest is the volume's.

Keep the data folders, the backup folder and the log folder on an encrypted volume: BitLocker
on Windows, LUKS (dm-crypt) on Linux, or the disk encryption of a cloud provider or of the
storage itself (encrypted managed disks, self-encrypting drives). The server needs nothing set
for it and does not check for it. Encrypt a backup as well when it is moved off the machine.
A volume's encryption protects a disk that is taken, lost or thrown away, and a snapshot of it
read elsewhere; it does not protect against an account of the running machine that may read
the files, which the file permissions of the folders are for (the server's account and the
machine's administrators only).

What the server does protect in those files, whatever the volume:

* users' passwords are stored as Argon2 hashes, never the passwords;
* the passwords of processes' data sources are sealed with the server's key where it has one,
  and the configuration's secrets and TLS private keys can be written sealed with it
  ([secrets at rest](#secrets-at-rest)); that key is kept apart from the data;
* the audit log is hash-chained, so a change to it shows (`saltydb --verify-audit-log`); it is
  not encrypted.

## Between the nodes of a cluster

The nodes of a cluster send each other the cells, the model and forwarded requests. A cluster
with a node on another machine does not start without TLS between its nodes (`Cluster.Tls`:
both sides show a certificate that names their node, see
[configuration](configuration.md#cluster)); `Cluster.AllowUnencrypted` lets one start without,
for a network only the nodes reach, and the server then logs a warning at every start. A
cluster whose addresses are all this machine's (`127.0.0.1`, `::1`, `localhost`) starts
without either. Without TLS the secret is at least 32 characters: a node that is reached proves it to
whoever names a member, and what it answers lets a stranger try secrets on a machine of their own, as
does what is heard on the way. Make one with `openssl rand -hex 32`. Every connection between nodes proves the cluster's `Secret` first, with or
without TLS. Before that each side tells its wire version (eight bytes, inside TLS where the
cluster has it): it is no secret, and whatever connects to the port and tells none, or another,
is closed before any message of it is read. In the proof each side says which number of the cluster it
is and which nodes it knows to be declared lost: a node whose number is among them is refused, and
its number counts, not its name. Until both sides have proven the secret a
connection carries the handshake's own messages and no other, on both ends: a frame of more than
64 KiB is refused by its length with none of it read, and a message of cells is refused as its
name is read, so what has not shown the secret gets no more memory than a handshake takes. A
message a node does not expect is named in its error, not written out in it. The version a node is told comes before the proof
too: in a cluster without TLS, whatever answers at a node's address with another version is
named as that node in the warning and not connected to again for 5 seconds (it could as well
not answer).

**One node, or the secret, is everything.** What a node asks of another is not checked for rights: it
names the user and their groups, or none for cells, and is taken at its word. So whoever controls a
node, or has the secret (with TLS: and a node's certificate), reads every cell of every database and
changes anything in anybody's name. Keep each node, its data folder and its configuration as you
would keep all the data.

**A node that was removed** (`RemoveNode`) is answered by the others no more once it has left its
groups, though `Cluster.Nodes` lists still name it, and serves none of its users (`503`) from the moment it
learns of its removal. One that is cut off then does not learn of it, and goes on by the model it has.
So stop its process at once, empty its data folders and take it out of the other nodes' lists. Its files
hold the secret: without TLS change that on every node; with TLS a certificate names its node alone,
so the removed one lets nobody in as another. (A certificate is not revoked: one that is stolen while
its node is a member is shut out by a new authority.)

**The peer port is the nodes' alone.** A node has room for 64 connections that have yet to prove the
secret, each for 5 seconds: anybody who reaches the port can fill them, and keep a node that starts, or
lost its connection, from connecting. Connections that are open go on. Let a firewall admit the
cluster's nodes only.

**A node declared lost** (`saltydb.DeclareNodeLost`) is out of the cluster for good, and a group may go
on with one copy: the one request that lets a node change data without a majority of the copies. Only a
full administrator (`ADMIN`) may send it. Data, security and operations administrators may not, nor an
administrator who acts as another user (that user's rights count, and nobody can act as an
administrator); `Security.ReauthMinutes` applies. There is no setting for it, no process function, and
nothing does it by itself. Every use is in the event log of the node asked, with the user, the node, its
number and the groups that go on alone (begun, done, not finished, or why it was refused; a preview
too), and each such group in that of the node whose copy it goes on with. What was begun, done or not
finished is in the audit log of every database that has one; previews and refusals for the state of
the cluster are in the event log only, at level `Info`. The catalog keeps who declared the node lost and when (`Lost` in
`saltydb.ClusterStatus`). In a cluster of two the first sign-in of an account that day may take ten
seconds while the other node is gone, as its use cannot be noted; it passes. An account that is past
`Security.MaxInactiveDays` is refused then as always.

## Cryptography and FIPS 140-3

The server's cryptography is not FIPS 140-3 validated. TLS is rustls with the ring provider;
passwords are hashed with argon2; HMAC, SHA-256 and the sealing of secrets are ring's. None of
these runs as a validated module, and the server has no FIPS mode: it is not for a deployment
that requires FIPS 140-3 validated cryptography.

## Not yet supported

* `RESERVE` grants what `WRITE` does.
* A setting that closes ODBC to processes: with `AllowExecuteCommand` and `AllowFilesOutsideDirectory`
  off, a process still opens any data source a driver on the machine reaches, files by a file driver
  among them. Install only the drivers processes need.
* A limit to the size of a document (`Contents('Blobs')`), which `ADMIN` and `DataAdmin` upload:
  `Server.MaxRequestBytes` does not hold for it. It goes to the processes' folder: put that on a
  volume of its own (`Processes.FileDirectory`) where it could fill the data's.
* An address of its own for administration, client certificates for users, revoking a node's certificate,
  and taking up a renewed certificate or cluster secret without a restart.
