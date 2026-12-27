# Country searches

`searches.json` holds 809 searches with known answers for the United States, Denmark, Argentina and Japan: places, streets, named places and addresses, typed whole, half typed and with typos.

Serve a pack and score it, for one country or for every country it covers:

```sh
og serve packs/denmark --bind 127.0.0.1:8080
node bench/countries/check.mjs http://127.0.0.1:8080 Denmark
```

It prints how many searches had the right answer first and in the top five, how long they took and what was missed.
It exits with an error when fewer than 70% are right first.

The samples are small, 20 searches of each kind, so use them to find mistakes and catch regressions, not to rank geocoders.

170 United States addresses come from the National Address Database.
Everything else was sampled from OpenStreetMap, © OpenStreetMap contributors, under the [ODbL](https://www.openstreetmap.org/copyright).
