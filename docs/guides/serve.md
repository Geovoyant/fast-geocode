# Serve the API

Start the API with the name of a pack in your og home directory, or pass a path to a pack on disk.

```sh
og serve canada-ontario
```

When the server starts, it prints the pack path and the address it's listening on.
By default, the API is at [http://127.0.0.1:8080](http://127.0.0.1:8080) and accepts connections from this machine only.

## `--bind`

To listen on another address or port, use `--bind`.

```sh
og serve canada-ontario --bind 0.0.0.0:8080
```

## Endpoints

og serves `/geocode`, `/places`, `/autocomplete` and `/reverse` for geocoding, `/jobs` for CSV files, `/healthz` and `/readyz` for health, `/version` for the build and pack it is serving, and `/openapi.json` for its contract.
See the [API reference](../../contract/openapi.json) for every endpoint and parameter.

Single lookups are GET and stateless, so they cache well behind a CDN.
`/geocode`, `/places` and `/reverse` also take a batch of up to 1,000 lookups as a JSON array, sent as `QUERY` or `POST`.
Responses are compressed with zstd or gzip when the client's `Accept-Encoding` allows it.

## Health checks

Use `/healthz` as a load balancer's liveness check and `/readyz` as its readiness check.
The server opens the pack before it starts listening, so during startup a probe may fail to connect or have its connection reset.
Once the server is listening with the pack open, `/readyz` returns HTTP `200`.
Both endpoints return an empty body.

## Deploying

To deploy og, copy the binary and the pack.
There is no database to provision or migrate.

The server memory-maps the pack at startup. The operating system loads its pages as the server reads them.
A server with less memory than the pack still answers, but more slowly, because it reads from disk more often.
More memory makes it faster until the whole pack fits.
On a server where it does not fit, up to eight searches run at once per CPU, because each mostly waits for the disk.

A search may run for 30 seconds, and may wait up to 10 seconds for its turn on a busy server.
Set `--lookup-timeout-ms` to end slow searches sooner, with a [`timeout`](../responses.md) error.

A search box that sends `/autocomplete` on every keystroke can add `session=` with an id of its own to each request.
The server then drops a request of that session that is still waiting or running when the next one arrives, with a [`superseded`](../responses.md) error, and searches only the newest.
Requests without `session` are never dropped this way.

A server whose pack doesn't fit in memory also remembers which parts of it were in use, in a small `.hot` file beside the pack, and loads them again after a restart.
The file holds no searches. To use it, run the server as a user that can write to the pack file and its directory.

The server also keeps the answers of repeated searches in memory, up to 64 MiB, so from its third time a search returns at once.
The server can start on demand on platforms such as Cloud Run or Fly Machines.

To update, build a new pack, swap the file and restart.
On `SIGTERM`, og gives in-flight requests time to finish and closes any that are still open when the shutdown timeout expires.

## Docker

Build the image, then mount a pack at `/packs/pack`.

```sh
docker build -t fast-geocode .
docker run -p 8080:8080 -v ~/.local/share/fast-geocode/packs/canada-ontario:/packs/pack:ro fast-geocode
```

The image's health check runs `fast-geocode health`, which asks `/readyz`.
Kubernetes can probe `/readyz` directly.

CSV job results from `/jobs` go under `/tmp` in the container.
Mount a volume there to keep them across restarts.
With `--read-only`, mount a tmpfs at `/tmp`.

### Build a pack with Docker

The image uses `fast-geocode` as its entrypoint, so it can also build a pack from a local `.osm.pbf` file.
Mount a writable output directory. On Linux, run as your own user so the container can write to it.

```sh
mkdir -p packs
docker run --rm --user "$(id -u):$(id -g)" \
  -v "$PWD/monaco.osm.pbf:/data/monaco.osm.pbf:ro" \
  -v "$PWD/packs:/packs" \
  fast-geocode \
  pack build --input /data/monaco.osm.pbf --pack /packs/monaco
```
