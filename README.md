<p align="center">
  <img src="assets/fast-geocode.svg" width="104" height="104" alt="">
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

On a **1 CPU, 2 GB** server, FastGeoCode sustained **100 address searches per second** across Denmark with **2.6 ms p95 latency**.
See the [small-server measurements](bench/rivals/results/denmark-1c-2g.jsonl) and [six-engine comparison](#benchmarks).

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
| Denmark HTTP test | 1 logical CPU | 338 MiB peak in a 2 GB instance | 118 MiB index |
| US benchmark, 48.9 million records | 1 logical CPU | 2.0 GiB peak process RSS | 3.17 GB for the two index files |
| US service configuration | 2 vCPUs | 4 GB RAM | 5 GB persistent volume |

The first three rows are measurements, and the last is a deployed configuration.
Allow room for the OS, concurrent requests, CSV jobs and index updates.
For Monaco, the server answered 377 distinct sequential address requests with `country=MC&limit=1`.
Its peak resident set was 40,716 KiB. This is a light workload, not a minimum VM size.

**Building takes more space than serving.** Build on a larger machine and transfer the completed Pack.
The [build guide](docs/guides/build-a-pack.md#memory-and-disk) explains preflight checks, `--memory-budget-mb` and `--scratch-budget-mb`.
Keep the Pack files together and check `/readyz` after startup.

## Benchmarks

### Six geocoders on the same machine

Each engine served the same Denmark OpenStreetMap extract on one AMD EPYC 7R13 host with 32 GB RAM.
Four CPUs ran the server and four ran 64 concurrent clients. Each engine ran alone, with a warm-up and two timed rounds in opposite order.

| Engine | Addresses/s | Autocomplete/s | Reverse/s | Serving MiB | Correct / 1,000 | With a typo / 1,000 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Tachyon | 15,008 | 18,375 | 39,877 | 56 | 1,000 | 784 |
| **FastGeoCode** | 2,845 | 2,405 | 7,967 | 486 | 1,000 | 995 |
| open-geocode | 2,651 | 2,311 | 7,195 | 442 | 1,000 | 995 |
| Photon | 763 | 639 | 845 | 2,635 | 999 | 767 |
| Pelias | 579 | 1,219 | 1,026 | 10,009 | 547 | 50 |
| Nominatim | 100 | — | 290 | 2,780 | 995 | 13 |

**Tachyon** served the most requests and used the least memory. **FastGeoCode** and **open-geocode** tied for the most correct first results on misspelled addresses.
All three got every clean address in the sample right.

- **Speed** is the mean HTTP 200 responses per second across two rounds. The load generator drew from 500,000 address records. Requests can repeat, and an empty response can count toward throughput.
- **Accuracy** is scored separately. The first result must match the street and house number within 100 metres. The typo test changes the street spelling. Both use addresses from the indexed data.
- **Memory** is the higher of two end-of-round readings including mapped files. Nominatim had four failed address requests and varied from 31 to 170 responses/s. It lacks autocomplete. Pelias ran without its optional interpolation service.

[Raw results](bench/rivals/results/denmark-8c-32g.jsonl) · [Reproduce the benchmark and review engine settings](bench/rivals/README.md)

### US performance on distinct queries

FastGeoCode processed **10,000 distinct US queries in 335.7 seconds** on one pinned CPU.
Median latency was **1.56 ms** and p95 was **174 ms**. These direct engine timings exclude HTTP, startup and serialization.
The workload included 3,000 full federal addresses, 3,000 shortened addresses, 2,000 localities and 2,000 ZIP codes, each requesting one result.

On a separate US quality check, **271 of 389** first results were correct (69.7%).
For official addresses, 64 of 170 had the right house number within 50 metres.
The Denmark results do not predict US accuracy. Run the [country benchmarks](bench/countries) on your own Pack before deploying.

## Reference and licensing

- [Local HTTP API](contract/openapi.json) · [Read a response](docs/responses.md) · [Migrate an existing client](docs/compatibility/index.md)
- [Contributing](CONTRIBUTING.md) · [Client releases](clients/RELEASING.md)

Maintained by [Geovoyant](https://geovoyant.com), built from [open-geocode](https://github.com/open-geocode-rs/open-geocode).
Code is [Apache-2.0](LICENSE). See [NOTICE](NOTICE) for credits.
OpenStreetMap data is licensed under the [ODbL](https://www.openstreetmap.org/copyright). Display “© OpenStreetMap contributors” with results and preserve other source credits.
On the hosted Free plan, include a visible Geovoyant credit.
