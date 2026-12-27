# fast-geocode

Fast, free, open source address and place search for the whole world.
It runs from one file on your own machine, and you can build that file from [OpenStreetMap](https://www.openstreetmap.org) data.

- **Find an address or place** from a full search.
- **Autocomplete** while someone types.
- **Reverse search** for the address at a position.
- **Batches** of up to 1,000 searches in a request, or a CSV file of up to 1,000,000 rows.

Made by [Geovoyant](https://geovoyant.com).
fast-geocode is a fork of [open-geocode](https://github.com/open-geocode-rs/open-geocode), with improvements.

## Run your own server

fast-geocode runs on Linux.
On a Mac or Windows computer, run it in Docker, as [the server guide](docs/guides/serve.md) shows.
You need Git and [Rust](https://rustup.rs).

```sh
git clone https://github.com/Geovoyant/fast-geocode.git
cd fast-geocode
cargo build --release --locked --all-features
```

Download a country from [Geofabrik](https://download.geofabrik.de) and the popularity data, then build the search file.
This example uses Denmark.

```sh
curl -LO https://download.geofabrik.de/europe/denmark-latest.osm.pbf
curl -LO https://qrank.toolforge.org/download/qrank.csv.gz
./target/release/fast-geocode pack build --input denmark-latest.osm.pbf --pack packs/denmark --qrank qrank.csv.gz
./target/release/og serve packs/denmark --bind 127.0.0.1:8080
```

Always pass `--qrank`.
It tells the search how well known each place is, so a city comes before a shop with the same name.

## Search

```sh
curl "http://127.0.0.1:8080/geocode?q=Nyhavn+1,+Copenhagen&limit=1"
curl "http://127.0.0.1:8080/autocomplete?q=Nyha"
curl "http://127.0.0.1:8080/reverse?lat=55.6798&lon=12.5907"
curl http://127.0.0.1:8080/geocode \
  --header "Content-Type: application/json" \
  --data '[{"q": "Nyhavn 1, Copenhagen"}, {"q": "Aarhus"}]'
```

Answers are GeoJSON.
Each one says how exact its position is, and which parts of the address matched.

## Learn more

- [Build a file](docs/guides/build-a-pack.md) for several countries, or with more address data.
- [Run the server](docs/guides/serve.md) with Docker or in the cloud.
- [Search a CSV file](docs/guides/batch-csv.md) without a server.
- [Read the answers](docs/responses.md), field by field.
- [Switch from Google, Mapbox, HERE or Precisely](docs/compatibility/index.md) and keep your request format.

## Accuracy

We keep [809 searches with known answers](bench/countries) for the United States, Denmark, Argentina and Japan.
Run them against your own server to see what it gets right, and to catch a change that makes one country worse.

## License

The code is under the [Apache License 2.0](LICENSE), with credits in [NOTICE](NOTICE).
Search files built from OpenStreetMap are under the [Open Database License](https://www.openstreetmap.org/copyright).
Show "© OpenStreetMap contributors" wherever you show results.
