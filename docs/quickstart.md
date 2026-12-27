# Get started

Build and serve a pack for Ontario, Canada. Use it to look up an address, a place name, and a pair of coordinates.
To use another region, choose its ID from the catalog.

## 1. Build the programs

You need Git and [Rust](https://rustup.rs).

```sh
git clone https://github.com/Geovoyant/fast-geocode.git
cd fast-geocode
cargo install --locked --path . --all-features
```

This installs two programs.

- `og` builds and serves packs, and opens the interactive interface.
- `fast-geocode` runs batch CSV geocoding, benchmarks and lower-level pack tools.

Check that og is installed.

```sh
og --version
```

## 2. Build a pack

```sh
og build --region canada/ontario
```

og downloads Ontario's OpenStreetMap extract, then builds a pack from it.
It prints a line for each step, then a `Pack ready` line with the pack's path, record count and size.

> **Performance**
>
> Ontario's 2 million addresses build in about a minute on a 24-core machine, into one 324 MB file.

## 3. Serve it

Serve the pack with `og serve`.

```sh
og serve canada-ontario
```

```txt
Serving <og home>/packs/canada-ontario at http://127.0.0.1:8080
```

## 4. Query it

Forward geocode a free-form address with `/geocode`.

```sh
curl 'http://127.0.0.1:8080/geocode?q=10+King+Street+Toronto'
```

Find a place by name, such as a landmark, a shop or a town, with `/places`.

```sh
curl 'http://127.0.0.1:8080/places?q=CN+Tower'
```

Reverse geocode a point with `/reverse`.

```sh
curl 'http://127.0.0.1:8080/reverse?lon=-79.38&lat=43.65'
```

All three endpoints return GeoJSON `FeatureCollection` objects with coordinates in `[longitude, latitude]` order.
Forward and place lookups include a ranking score. A reverse lookup includes the distance in metres to the nearest address, street or place.
See [Responses](responses.md) for the fields.

## Use the interactive interface

og can also do all of this from an interactive interface in the terminal.
Run `og` with no arguments.

```sh
og
```

Pick a region from the catalog to build a pack. You can also search a pack or geocode a CSV file from the interface.

## Next steps

- [Build a pack](guides/build-a-pack.md) covers multiple regions, optional data sources, and memory limits.
- [Serve the API](guides/serve.md) covers the bind address, health checks and deploying.
- [Batch geocode a CSV](guides/batch-csv.md) geocodes a whole file of addresses offline.
- The [API reference](../contract/openapi.json) lists every endpoint and parameter.
