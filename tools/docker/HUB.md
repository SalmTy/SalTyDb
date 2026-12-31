# SalTyDB

A TM1-compatible, in-memory OLAP database server written in Rust: the TM1 REST API, rules without
feeders, MDX, processes, chores, sandboxes and security. It is in beta.

```
docker run -p 127.0.0.1:8080:8080 -e SALTYDB_ADMIN_PASSWORD=choose-a-long-one -v saltydb-data:/var/lib/saltydb tsalminen/saltydb
```

The container serves one database, `SalTyDB`, on port 8080. `Admin` signs in first with that password
(12 characters at least); change it afterwards. Ask it for its cubes:

```
curl -u Admin http://127.0.0.1:8080/api/v1/Cubes
```

* **Tags:** one for each release (`0.9.0-beta.28`); `latest` is the newest. Linux x64.
* **Data and logs** are in the volume at `/var/lib/saltydb`. The server runs as uid 10001, not as root.
* **Configuration:** mount yours at `/etc/saltydb/saltydb.json`. TLS, secrets, users and clusters are in
  [installation](https://github.com/SalmTy/SalTyDb/blob/main/docs/installation.md#containers) and
  [configuration](https://github.com/SalmTy/SalTyDb/blob/main/docs/configuration.md).
* **Before upgrading** read the [release notes](https://github.com/SalmTy/SalTyDb/releases).
* **An example application:** [SalTyDbSites](https://github.com/SalmTy/SalTyDbSites), a planning website.

Sources: [github.com/SalmTy/SalTyDb](https://github.com/SalmTy/SalTyDb). Licence: GNU AGPL 3.0, or a
[commercial licence](https://github.com/SalmTy/SalTyDb/blob/main/COMMERCIAL-LICENSE.md). The notices of
the components in the image are in `/usr/share/doc/saltydb`. SalTyDB is not affiliated with or endorsed
by IBM; TM1 is a trademark of IBM.
