<p align="center">
  <img src="assets/fast-geocode.svg" width="76" height="76" alt="">
</p>
<h1 align="center">FastGeoCode</h1>
<p align="center">Search addresses and places in Rust, from a single city to the planet.</p>
<p align="center">
  <a href="https://github.com/Geovoyant/fast-geocode/actions/workflows/ci.yml"><img alt="Engine CI" src="https://github.com/Geovoyant/fast-geocode/actions/workflows/ci.yml/badge.svg?branch=main"></a>
  <a href="Cargo.toml"><img alt="Rust 1.95+" src="https://img.shields.io/badge/Rust-1.95%2B-b7410e"></a>
  <a href="LICENSE"><img alt="Apache 2.0" src="https://img.shields.io/badge/license-Apache_2.0-176faf"></a>
  <a href="https://www.openstreetmap.org/copyright"><img alt="OpenStreetMap data" src="https://img.shields.io/badge/data-OpenStreetMap-147c61"></a>
</p>

FastGeoCode is a fast, memory-efficient geocoder built on OpenStreetMap.
It serves address search, autocomplete, reverse geocoding and batches from a memory-mapped index called a **Pack**.
Copy the binary and Pack to a Linux machine and start serving. No database or search cluster is required.

On **10,000 distinct US queries** the latest search optimization delivered **1.22× throughput** and used **17.6% less CPU time** than the previous version.
A small Monaco server used **40 MiB** of resident memory in a separate test.

[Hosted US geocoder](#hosted-us-geocoder) · [Self-host](#self-host-one-country) · [Server sizing](#server-sizing) · [Benchmarks](#benchmarks) · [Clients](clients/README.md) · [AI agents](llms.txt)

## Hosted US geocoder

Use Geovoyant’s hosted service for free, including commercial applications, under the [hosted terms](https://geovoyant.com/terms#building-on-foundation-data).
Self-hosting lets you choose a different region and run without hosted quotas.

> **Rollout status** — The hosted geocoding routes and registry packages are pending release.
> The examples below describe the hosted interface. [Run locally](#self-host-one-country) to use the engine today.

| Access | Requests per minute | Results per UTC day |
| --- | ---: | ---: |
| Anonymous, no key | 30 | 1,000 |
| Free account with bearer token | 120 | 5,000 |

Anonymous callers can make one request at a time, up to 1,000 requests a day per IP or unclaimed agent.
They also share a global pool of 100,000 anonymous data requests per day by default.
On Free, the daily result limit applies to each caller and organization within the plan’s structured record allowance.
A search returning three suggestions counts as one request and three results. A miss counts as one request and zero results.

### Try an address without a key

```sh
curl -fsSG https://api.geovoyant.com/api \
  --data-urlencode 'q=350 5th Avenue, New York, NY 10118'
```

Check that `features` contains a match, then read `features[0].geometry.coordinates` as **longitude, latitude**.
For this address, expect approximately `[-73.9850, 40.7484]`.
Check `properties.label` before using the point. Some street positions are estimates.

### Increase your limits for free

1. [Sign in to Geovoyant](https://app.geovoyant.com) and select your organization.
2. Open **Settings → Developers → API keys** and create a server key.
3. Load it from your secret manager as `GEOVOYANT_API_KEY`. Send it in the authorization header on each request.

```sh
curl -fsS 'https://api.geovoyant.com/reverse?lat=40.748429&lon=-73.985033' \
  -H "Authorization: Bearer $GEOVOYANT_API_KEY"
```

Keep tokens out of URLs, browser code and AI prompts. On HTTP 429, wait for `Retry-After`.

See [JavaScript and TypeScript](clients/javascript/), [Python and CSV](clients/python/), [Excel and Google Sheets](clients/spreadsheets/), [Go](clients/go/) and [Java, C# and Rust](clients/openapi/).
For Claude and ChatGPT, [connect through MCP](clients/README.md#agents-and-api-clients). For other tools, use the [hosted OpenAPI contract](clients/openapi/openapi.yaml).

## Self-host one country

Use Linux with Git and [Rust](https://rustup.rs), or follow the [Docker guide](docs/guides/serve.md).
This example downloads Denmark, builds its index and starts the local HTTP server.

```sh
git clone https://github.com/Geovoyant/fast-geocode.git
cd fast-geocode
cargo build --release --locked --all-features
./target/release/og build --region denmark
./target/release/og serve denmark --bind 127.0.0.1:8080
```

In a second terminal, try the local API.

```sh
curl -fsSG http://127.0.0.1:8080/geocode \
  --data-urlencode 'q=Nyhavn 1, Copenhagen' -d country=DK -d limit=1
curl -fsS 'http://127.0.0.1:8080/autocomplete?q=Nyha'
curl -fsS 'http://127.0.0.1:8080/reverse?lat=55.6798&lon=12.5907'
curl -fsS http://127.0.0.1:8080/geocode -H 'Content-Type: application/json' \
  --data '[{"q":"Nyhavn 1, Copenhagen"},{"q":"Aarhus"}]'
```

- **Limit the index** with `--region`. Run `og` without arguments to browse regions. Repeat `--region` to combine countries or provinces.
- **Limit a query** with `country=DK` or `country=DK,SE` on the local geocoding endpoint. Use two-letter ISO codes. A filter can only return countries in the Pack.
- **Bring your own data** with [OpenAddresses or other sources](docs/guides/build-a-pack.md). When using the low-level `fast-geocode pack build` command, pass `--qrank qrank.csv.gz` with [QRank](https://qrank.toolforge.org/download/qrank.csv.gz) for popularity ranking.
- **Run batches** of up to 1,000 queries in a JSON request or [process a CSV](docs/guides/batch-csv.md) with up to 1,000,000 rows. Hosted client batches use individual requests.

## Server sizing

Start with the smallest region that covers your users. The operating system reads index pages on demand, so the Pack can exceed RAM. An SSD helps when reads miss the page cache.

| Deployment | CPU | Memory | Disk |
| --- | --- | --- | --- |
| Monaco HTTP test | 1 logical CPU | 40 MiB peak process RSS | About 2.3 MiB for the two index files |
| US benchmark, 48.9 million records | 1 logical CPU | 2.0 GiB peak process RSS | 3.17 GB for the two index files |
| US service configuration | 2 vCPUs | 4 GB RAM | 5 GB persistent volume |

The first two rows are measurements, and the last is a deployed configuration.
Allow room for the OS, concurrent requests, CSV jobs and index updates.
For Monaco, the server answered 377 distinct sequential address requests with `country=MC&limit=1`.
Its peak resident set was 40,716 KiB. This is a light workload, not a minimum VM size.

**Building takes more space than serving.** Build on a larger machine and transfer the completed Pack.
The [build guide](docs/guides/build-a-pack.md#memory-and-disk) explains preflight checks, `--memory-budget-mb` and `--scratch-budget-mb`.
Keep the Pack files together and check `/readyz` after startup.

## Benchmarks

[The search optimization](https://github.com/Geovoyant/fast-geocode/pull/43) compared `8a04940` with `7bd4abc` using one pinned CPU on the same US Pack.
Each of two paired trials used 3,000 full federal addresses, 3,000 shortened addresses, 2,000 localities and 2,000 ZIP codes.
Each query requested one result. These are direct engine times, excluding startup, HTTP and serialization.

| Metric | Before | After |
| --- | ---: | ---: |
| 10,000 distinct queries | 408.3 s | 335.7 s |
| Median lookup | 7.37 ms | 1.56 ms |
| 95th percentile | 200 ms | 174 ms |
| CPU time per query | 39.95 ms | 32.92 ms |
| Peak resident memory | 2,055 MiB | 2,047 MiB |

ZIP codes and localities benefited most. Full addresses still account for most of the work.
In a separate trial on 100,000 addresses, CPU time rose from 88.00 to 91.57 ms per query. The mixed workload gain depends on the query mix.
Both builds returned identical ordered results in 757,936 comparisons.
Both scored **271/389 (69.7%)** on the US quality check, below the 70% target.
For the official-address subset, 64/170 had the right house number within 50 metres.
Coverage depends on local address data. Run the [country benchmarks](bench/countries) on your own Pack before deploying.

## Reference and licensing

- [Local HTTP API](contract/openapi.json) · [Read a response](docs/responses.md) · [Migrate an existing client](docs/compatibility/index.md)
- [Contributing](CONTRIBUTING.md) · [Client releases](clients/RELEASING.md)

Maintained by [Geovoyant](https://geovoyant.com), built from [open-geocode](https://github.com/open-geocode-rs/open-geocode).
Code is [Apache-2.0](LICENSE). See [NOTICE](NOTICE) for credits.
OpenStreetMap data is licensed under the [ODbL](https://www.openstreetmap.org/copyright). Display “© OpenStreetMap contributors” with results and preserve other source credits.
On the hosted Free plan, include a visible Geovoyant credit.
