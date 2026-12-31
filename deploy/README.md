# US address pack

The server image includes the release manifest at `/usr/share/fast-geocode/us-nad-r24.sha256`. Supply the three matching files separately. From the data directory, run `sha256sum -c /path/to/us-nad-r24.sha256` before starting `fast-geocode serve --pack pack.ogp --bind 127.0.0.1:8080`. The adjacent NAD index is loaded automatically. The checksums cover the OSM-trained US pack, places and USDOT National Address Database release 24.

Run `node deploy/check-us.mjs http://127.0.0.1:8080` from this repository. The probe compares the first response with its batch counterpart on both native endpoints and checks for an NAD result. Use free text without a layer, focus, language or bounds filter and a limit up to 10 for enriched address lookups. Reverse lookup uses the base map.

Data credits include © [OpenStreetMap contributors](https://www.openstreetmap.org/copyright) under ODbL and the [US Department of Transportation](https://www.transportation.gov/gis/national-address-database). Preserve native credits when building a hosted integration.
