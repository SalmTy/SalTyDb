# Getting started

## Build

Requires a stable Rust toolchain (1.99 or later, the `rust-version` of `Cargo.toml`: the version the tests run with). On Windows the MSVC build tools are needed for linking.

```bash
cargo build --release
```

The server binary is `target/release/saltydb` (`saltydb.exe` on Windows).

## Run

```bash
target/release/saltydb --config config/saltydb.example.json
```

Without `--config` (or the `SALTYDB_CONFIG` environment variable) the server hosts a single
database named `SalTyDB` on `127.0.0.1:8080`, storing data in `./data/SalTyDB`.
Stop it with Ctrl+C; the transaction log is flushed on shutdown.

## A first cube

```bash
curl -X POST localhost:8080/api/v1/Dimensions -H "Content-Type: application/json" -d '{"Name":"Region","Hierarchies":[{"Name":"Region","Elements":[{"Name":"Total","Type":"Consolidated"},{"Name":"North"},{"Name":"South"}],"Edges":[{"ParentName":"Total","ComponentName":"North"},{"ParentName":"Total","ComponentName":"South"}]}]}'
```

```bash
curl -X POST localhost:8080/api/v1/Dimensions -H "Content-Type: application/json" -d '{"Name":"Measure","Hierarchies":[{"Name":"Measure","Elements":[{"Name":"Sales"}]}]}'
```

```bash
curl -X POST localhost:8080/api/v1/Cubes -H "Content-Type: application/json" -d '{"Name":"Sales","Dimensions@odata.bind":["Dimensions(%27Region%27)","Dimensions(%27Measure%27)"]}'
```

```bash
curl -X POST "localhost:8080/api/v1/Cubes('Sales')/tm1.Update" -H "Content-Type: application/json" -d '{"Cells":[{"Tuple":["North","Sales"]}],"Value":10}'
```

```bash
curl -X POST "localhost:8080/api/v1/Cubes('Sales')/tm1.Update" -H "Content-Type: application/json" -d '{"Cells":[{"Tuple":["South","Sales"]}],"Value":5}'
```

```bash
curl -X POST "localhost:8080/api/v1/ExecuteMDX?\$expand=Cells(\$select=Value)" -H "Content-Type: application/json" -d '{"MDX":"SELECT {[Region].[Region].[Total]} ON 0 FROM [Sales] WHERE ([Measure].[Measure].[Sales])"}'
```

The last request returns `{..., "Cells":[{"Value":15}]}`.
