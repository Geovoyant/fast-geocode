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
  `REBUILD=fast-geocode` builds its file again there, and `ENGINES` names the geocoders to run.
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

## Denmark on 8 CPUs and 32 GB

Measured on Render on 2026-12-28, with 4 CPUs serving and 64 clients.
Speeds are the mean of two rounds, and accuracy counts the first answer.
Every line is in [`results/denmark-8c-32g.jsonl`](results/denmark-8c-32g.jsonl).

| | Addresses/s | Half-typed/s | Reverse/s | Serving MiB | Disk MiB | Build s | Build peak MiB | Address | Typo | Reverse | Known places |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| fast-geocode | 2,845 | 2,405 | 7,967 | 486 | 118 | 68 | 1,077 | 1000/1000 | 995/1000 | 999/1000 | 127/140 |
| open-geocode | 2,651 | 2,311 | 7,195 | 442 | 115 | 58 | 2,141 | 1000/1000 | 995/1000 | 999/1000 | 127/140 |
| tachyon | 15,008 | 18,375 | 39,877 | 56 | 45 | 2,124 | 5,149 | 1000/1000 | 784/1000 | 993/1000 | 135/140 |
| photon | 763 | 639 | 845 | 2,635 | 900 | 2,222 | 7,525 | 999/1000 | 767/1000 | 999/1000 | 131/140 |
| pelias | 579 | 1,219 | 1,026 | 10,009 | 660 | 403 | 6,785 | 547/1000 | 50/1000 | 999/1000 | 80/140 |
| nominatim | 100 | none | 290 | 2,780 | 9,046 | 1,905 | 5,149 | 995/1000 | 13/1000 | 995/1000 | 59/60 |

- Serving memory includes the mapped files.
- The build times of Photon and Tachyon include Nominatim's import and export, which they need, and their peaks include its import.
- Nominatim's two address rounds differed widely, at 31 and 170 a second.
- Nominatim was asked 60 of the 140 known places, because the other 80 are half typed.
- The wrong Pelias address answers that were logged fell back to the town. Pelias assigns some towns to a larger neighbour, which is the likely reason.

## fast-geocode and Tachyon again on small machines

Measured on Render on 2026-12-29, after fast-geocode began answering correctly spelt addresses before its parser runs.
fast-geocode is at `efcfa73` and Tachyon is the same version as above.
Top speed is from 16 clients that share the server's CPUs, as the mean of two rounds.
The numbers behind these tables are in [`results/denmark-1c-2g-2026-12-29.jsonl`](results/denmark-1c-2g-2026-12-29.jsonl) and [`results/denmark-2c-4g-2026-12-29.jsonl`](results/denmark-2c-4g-2026-12-29.jsonl), without the wrong answers the run also logs.

| | Addresses/s | Half-typed/s | Reverse/s | Serving MiB | Failed |
| --- | --- | --- | --- | --- | --- |
| fast-geocode, 1 CPU and 2 GB | 2,330 | 933 | 4,260 | 320 | 0 |
| tachyon, 1 CPU and 2 GB | 4,027 | 6,022 | 7,529 | 51 | 0 |
| fast-geocode, 2 CPUs and 4 GB | 4,954 | 1,858 | 9,364 | 318 | 0 |
| tachyon, 2 CPUs and 4 GB | 7,014 | 10,264 | 13,386 | 54 | 0 |

At a steady 100 searches a second, the median and the slowest 5% in milliseconds:

| | Address ms | Half-typed ms | Reverse ms |
| --- | --- | --- | --- |
| fast-geocode, 1 CPU and 2 GB | 0.6 / 1.2 | 1.1 / 2.8 | 0.4 / 0.8 |
| tachyon, 1 CPU and 2 GB | 0.4 / 0.9 | 0.3 / 0.7 | 0.3 / 0.6 |
| fast-geocode, 2 CPUs and 4 GB | 0.7 / 1.5 | 1.3 / 3.3 | 0.4 / 0.9 |
| tachyon, 2 CPUs and 4 GB | 0.5 / 1.1 | 0.4 / 1.0 | 0.3 / 0.7 |

First answers that were right, the same on both machines:

| | Address | Typo | Reverse | Known places |
| --- | --- | --- | --- | --- |
| fast-geocode | 1000/1000 | 992/1000 | 1000/1000 | 127/140 |
| tachyon | 1000/1000 | 763/1000 | 996/1000 | 135/140 |

- fast-geocode keeps the answers of repeated searches. With 150,000 addresses to draw from, an estimated 1 in 6 timed address searches on 2 CPUs and 1 in 20 on 1 CPU were repeats it had kept.
- fast-geocode built its file in 212 seconds with a peak of 732 MiB on 1 CPU, and in 131 seconds with a peak of 831 MiB on 2 CPUs.

## Denmark on 1 CPU and 2 GB

Measured on Render on 2026-12-28, at a steady 100 searches a second, with the clients on the same CPU.
Each cell is the median and the slowest 5% in milliseconds, as the mean of two rounds.
Every line is in [`results/denmark-1c-2g.jsonl`](results/denmark-1c-2g.jsonl).

| | Address ms | Half-typed ms | Reverse ms | Kept up | Serving MiB |
| --- | --- | --- | --- | --- | --- |
| fast-geocode | 1.8 / 2.6 | 1.7 / 4.4 | 0.2 / 1.1 | yes | 314 |
| open-geocode | 1.8 / 3.0 | 1.7 / 4.5 | 0.9 / 1.4 | yes | 348 |
| tachyon | 0.5 / 1.0 | 0.3 / 0.8 | 0.3 / 0.6 | yes | 50 |
| photon | 221.2 / 358.9 | 1,920.5 / 2,861.5 | 8.2 / 61.9 | 81 half-typed/s | 1,213 |

- fast-geocode also built its file there, in 246 seconds with a peak of 746 MiB. The other three served files built on the larger machine.
- No server failed a search.
- Nominatim and Pelias were left out, because each used more than 2 GB on the larger machine.

## Denmark on 2 CPUs and 4 GB

The same measurement on a larger machine.
Every line is in [`results/denmark-2c-4g.jsonl`](results/denmark-2c-4g.jsonl).

| | Address ms | Half-typed ms | Reverse ms | Kept up | Serving MiB |
| --- | --- | --- | --- | --- | --- |
| fast-geocode | 2.2 / 3.9 | 2.1 / 5.7 | 0.2 / 1.3 | yes | 328 |
| open-geocode | 2.4 / 4.2 | 2.2 / 6.2 | 1.2 / 2.0 | yes | 374 |
| tachyon | 0.6 / 1.3 | 0.4 / 1.0 | 0.4 / 0.8 | yes | 53 |
| photon | 14.0 / 30.9 | 13.8 / 57.0 | 7.0 / 14.2 | yes | 1,736 |

- fast-geocode built its file there in 167 seconds with a peak of 991 MiB.
