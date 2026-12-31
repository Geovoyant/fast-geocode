# Geovoyant Geocode

These clients use Geovoyant’s [hosted US geocoder](../README.md#hosted-us-geocoder). The [self-hosted engine](../README.md#self-host-one-country) has a separate [HTTP contract](../contract/openapi.json). Setting the client URL to a bare engine will not work.

The hosted routes and registry packages are pending release. Install from a checkout for development. The registry commands below apply after publication. Use a compatible test server until rollout.

| Client | Install after release | Source and usage |
| --- | --- | --- |
| JavaScript and TypeScript | `npm install @geovoyant/geocode` | [Browser and Node.js](javascript/) |
| Python and CLI | `python -m pip install geovoyant-geocode` | [Python, CSV, pandas, Polars and QGIS](python/) |
| Rust HTTP client | `cargo add geovoyant-geocode` | [Generated clients](openapi/) |
| Go | `go get github.com/Geovoyant/fast-geocode/clients/go` | [Go module](go/) |
| C# | `dotnet add package Geovoyant.Geocode` | [NuGet](openapi/) |
| Java | `com.geovoyant:geocode` | [Maven Central](openapi/) |
| Google Sheets and Excel | Copy the script into your spreadsheet editor | [Instructions](spreadsheets/) |

## Python

From the repo root, run `python -m pip install ./clients/python`. The client uses `GEOVOYANT_API_KEY` if set. Leave it unset for anonymous access.

```python
from geovoyant_geocode import Geocoder

geo = Geocoder()
hit = geo.geocode("350 5th Avenue, New York, NY 10118")
if hit:
    lon, lat = hit["geometry"]["coordinates"]
    print(hit["properties"].get("label"), lon, lat, hit.get("attribution"))
    print(geo.reverse(lat, lon))
```

For CSV, run `geovoyant-geocode sites.csv results.csv --column address`. Each nonblank address uses one lookup.

## JavaScript and TypeScript

Install with `npm install /absolute/path/to/fast-geocode/clients/javascript` from your project. For a server with a token, pass `{ apiKey: process.env.GEOVOYANT_API_KEY }` to the constructor. Keep public browser calls anonymous.

```js
import { Geocoder } from '@geovoyant/geocode';

const geo = new Geocoder();
const hits = await geo.batch(['Boston, MA', 'Seattle, WA']);
for (const hit of hits) {
  if (hit) console.log(hit.properties.label, hit.geometry.coordinates, hit.attribution);
}
```

Both clients preserve input order and use one request per lookup. Check for a missing match before reading coordinates. Keep credits with the results. [Limits, terms and authentication](../README.md#hosted-us-geocoder) apply across clients.

## Agents and API clients

Use [the hosted contract](openapi/openapi.yaml) for HTTP integrations. For Claude or ChatGPT clients supporting remote MCP, connect to `https://mcp.geovoyant.com/mcp` using Streamable HTTP. Follow the sign-in prompt if shown. Check for `geocode_place` in the tool list before calling it with `{"q":"Boston, MA"}`. Review the returned address, precision and source credits.

## Development

Run `clients/check.sh` from the repo root with Node 24 and Python 3.10+. Install pandas and Polars to run the two optional table tests. With the local hosted API on 127.0.0.1:18125 backed by a US index, install geopy 2.5.0 and run `python3 clients/checks/geopy_clients.py` to check seven client parsers. [Rebuild the generated clients](openapi/) when the contract changes. See [release setup](RELEASING.md).
