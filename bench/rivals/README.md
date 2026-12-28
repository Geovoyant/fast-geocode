# Six geocoders on one machine

This runs fast-geocode, [open-geocode](https://github.com/open-geocode-rs/open-geocode), [Photon](https://github.com/komoot/photon), [Tachyon](https://github.com/marselnenaj/tachyon), [Nominatim](https://nominatim.org) and [Pelias](https://pelias.io) one after another on the same machine, with the same OpenStreetMap extract and the same searches.

```sh
docker build -t geocoders bench/rivals
docker run --rm -v geocoders:/data geocoders
```

It needs 8 CPUs, 32 GB of memory and 60 GB of disk.
Every result is a line that starts with `RESULT`.
On [Render](https://render.com), `render.yaml` runs the same image.

## What it measures

- **Build**: time, highest memory and size on disk.
- **Speed**: address searches, half-typed searches and reverse lookups, from 1, 16 and 64 clients at once.
  The servers get half of the CPUs and the clients get the other half.
- **A small server**: whether it keeps up with 100 searches a second.
  Start the image on a smaller machine with the same `/data` to test that size.
- **Accuracy**: 1,000 addresses, the same number with one typo in the street, 1,000 reverse lookups, and the country's searches from [`../countries`](../countries).

## How it stays fair

- Nominatim imports the extract, and Photon and Tachyon build from Nominatim's export of it, as their documentation describes.
- Searches are drawn from up to 500,000 different addresses, so a server that remembers its last answers can reuse few of them.
- On a shared host, the run uses the CPUs that were least busy when it started, each on its own core where it can.
- Every server warms up on the same searches before it is timed, and the order is reversed in the second round.
- fast-geocode and open-geocode use QRank popularity, and Nominatim, Photon and Tachyon use Nominatim's Wikipedia importance.
- Photon and Elasticsearch get half of the memory as heap, up to 4 GB.

## What to keep in mind

- Nominatim does not answer half-typed searches and does not correct typos.
- Pelias also uses Who's On First areas, and runs here without its optional interpolation service.
- Many of the `../countries` searches outside the United States were sampled from Photon's data, which favors Photon.
- One country does not show how a server copes with the whole planet.
