# Geovoyant Geocode for Python

[Geovoyant/fast-geocode](https://github.com/Geovoyant/fast-geocode) provides the `geovoyant-geocode` Python distribution and CSV command. Import the `Geocoder` class from `geovoyant_geocode`.

Look up one address, reverse a point or append coordinates to a table. The client and CSV command use Python 3.10+ and the standard library. No API key is required for public geocoding.

From the checkout’s `clients/python` directory, install the package into your Python environment.

```sh
python -m pip install .
```

## Look up a place or address

```python
from geovoyant_geocode import Geocoder

client = Geocoder()
hit = client.geocode("350 5th Avenue, New York, NY 10118")
if hit is not None:
    lon, lat = hit["geometry"]["coordinates"]
    print(hit["properties"].get("label"), lon, lat, hit.get("attribution"))

address = client.reverse(37.7793, -122.4192)
nearby = client.geocode("King County", lat=47.61, lon=-122.33, lang="en")
matches = client.batch(["Boston, MA", None, "Marfa, TX", "Boston, MA"])
```

The module also exports `geocode`, `reverse` and `batch` functions with default settings. Forward lookups use `GET /api?q=...` and reverse lookups use `GET /reverse?lat=...&lon=...` at `https://api.geovoyant.com`. Supply latitude first to `reverse`. GeoJSON coordinates are longitude first.

A lookup returns the first GeoJSON Point Feature, with the collection's `attribution` and `sources` attached when available. An empty collection returns `None`. Check the label and source before relying on a point. A street address may be interpolated.

`batch` returns one entry per input in the original order, including duplicates. It makes one sequential request per nonblank string. Blank strings and `None` produce `None` without a request. Send only addresses you have permission to share with the service.

## Authentication, errors and limits

Set `GEOVOYANT_API_KEY` for an optional bearer token or pass `Geocoder(api_key=...)`. A custom `base_url` never inherits the environment key. Pass a key explicitly only to a trusted server. Redirects are disabled.

Requests use a 15-second socket timeout by default. On HTTP 429 or 503, the client retries once if the server's `Retry-After` delay is at most 60 seconds. Customize this with `Geocoder(timeout=20, max_retry_after=10)`. Set `max_retry_after=0` to disable retrying. A longer wait stops the operation immediately.

Invalid inputs raise `ValueError`. HTTP, transport and malformed-response failures raise `geovoyant_geocode.GeocodingError` and stop the batch. Check `error.status` and `error.retry_after` for the HTTP status and requested delay in seconds when available. See [request and record limits](https://docs.geovoyant.com/authentication#rate-limits).

## CSV

Use a UTF-8 file with a header. The default column is `address`.

```sh
geovoyant-geocode sites.csv geocoded.csv --column street_address
python -m geovoyant_geocode --column street_address < sites.csv > geocoded.csv
```

The command preserves input columns and row order. It appends `gv_lon`, `gv_lat`, `gv_label`, `gv_source` and `gv_attribution`. Unmatched rows have empty results. Headers must be unique and leave these names available. A named output file is replaced only after success. Standard output streams rows and can contain partial results on failure. The exit code is nonzero on failure.

## pandas and Polars

Install the desired extra from this directory with `python -m pip install '.[pandas]'` or `python -m pip install '.[polars]'`. Both adapters return a new frame with the same five output columns. Missing addresses and misses produce nulls.

```python
import pandas as pd
from geovoyant_geocode import geocode_dataframe

sites = pd.DataFrame({"address": ["Boston, MA", None]})
print(geocode_dataframe(sites, "address"))
```

```python
import polars as pl
from geovoyant_geocode import geocode_dataframe

sites = pl.DataFrame({"location": ["Marfa, TX", "Seattle, WA"]})
print(geocode_dataframe(sites, "location"))
```

## QGIS 3

Use a QGIS build with Python 3.10+ and install this package in its Python environment. Alternatively, run the following in the QGIS Python console with your local package directory.

```python
import sys
sys.path.insert(0, "/path/to/fast-geocode/clients/python")
```

Select a small vector layer with a text field named `address`. Open [examples/qgis_geocode.py](https://github.com/Geovoyant/fast-geocode/blob/main/clients/python/examples/qgis_geocode.py) in the console editor. Change the field name on the last line if needed and run the script. It processes every feature synchronously and adds a temporary WGS84 point layer, leaving the original intact. Unmatched records have no geometry. Save the new layer to keep it. For large inputs, run the CSV command outside QGIS and import the result with `gv_lon` as X and `gv_lat` as Y.

## License and attribution

The Python client uses the [Apache License 2.0](https://github.com/Geovoyant/fast-geocode/blob/main/clients/python/LICENSE). Hosted service use and returned data have separate terms.

Credit Geovoyant visibly on the Free plan. Retain source credits and license links on every plan. For OpenStreetMap results, show © [OpenStreetMap contributors](https://www.openstreetmap.org/copyright) near the results. Credit the U.S. Census Bureau for Census results. Consult the [geocoding terms and guidance](https://docs.geovoyant.com/geocoding#commercial-use-and-attribution) before distributing results.

## Tests

Run `python -m unittest discover -s tests -v` from this directory. Tests use a local HTTP server. The dataframe tests run when the corresponding libraries are installed.

## Build from source

Run these commands in `clients/python` to build the source archive and wheel in `dist/`.

```sh
python -m pip install build
python -m build
```
