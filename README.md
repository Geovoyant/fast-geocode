# fast-geocode

Fast place and address search for the whole world, served from one file on your own machine.
Made by [Geovoyant](https://geovoyant.com).

fast-geocode is a modified version of [open-geocode](https://github.com/open-geocode-rs/open-geocode) by Abhigyaan Jha and the open-geocode contributors.
It is a separate project, and they do not maintain or endorse it.

The programs are still called `og` and `open-geocode`, and the [open-geocode docs](https://opengeocode.com/docs/) describe how to use them.

## What we are changing

- Better autocomplete and town matching outside the United States.
- Search tests for many countries, so a change that makes one place worse is caught.
- Updates from OpenStreetMap without rebuilding the whole file.

The Git history shows every change made since the fork.

## Try it

You need Rust and an [OpenStreetMap extract](https://download.geofabrik.de).

```sh
cargo build --release
curl -O https://qrank.toolforge.org/download/qrank.csv.gz
./target/release/open-geocode pack build --input denmark-latest.osm.pbf --pack packs/denmark --qrank qrank.csv.gz
./target/release/og serve packs/denmark --bind 127.0.0.1:8080
curl "http://127.0.0.1:8080/autocomplete?q=Nyhavn+1"
```

Always pass `--qrank`.
It tells the search how well known each place is, so a city comes before a shop with the same name.

## License

The code is under the [Apache License 2.0](LICENSE), with the original credits in [NOTICE](NOTICE).
OpenStreetMap data is © OpenStreetMap contributors, under the [Open Database License](https://www.openstreetmap.org/copyright).
